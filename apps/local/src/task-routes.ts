import { Readable } from 'node:stream'
import { setTimeout as delay } from 'node:timers/promises'
import type { FastifyInstance } from 'fastify'
import { TaskCommand, TaskView, type TaskEvent } from '@forgecrade/contracts'
import { Conflict } from '@forgecrade/domain'
import type { TaskService } from './task.js'

export const taskPath = '/api/tasks/atlas-toy/run-001'
function terminal(event: TaskEvent | undefined) {
  return event && ['approved', 'rejected', 'failed', 'invalidated'].includes(event.status)
}
function frame(event: TaskEvent) {
  return 'id: ' + event.sequence + '\ndata: ' + JSON.stringify(event) + '\n\n'
}
export function taskRoutes(app: FastifyInstance, service: TaskService, cookie: string) {
  const closing = new AbortController()
  app.addHook('preClose', async () => closing.abort())
  app.addHook('onRequest', async (req, reply) => {
    if (!req.headers.cookie?.split(/;\s*/).includes(cookie))
      return reply.code(401).send({ code: 'session_required' })
    if (req.url.includes('?'))
      return reply.code(400).send({ code: 'invalid_query' })
  })
  app.get(taskPath, async () => TaskView.parse(service.read()))
  app.post(taskPath, async (req, reply) => {
    const parsed = TaskCommand.safeParse(req.body)
    if (!parsed.success) return reply.code(400).send({ code: 'invalid_command' })
    try {
      const view = service.command(parsed.data)
      if (view.events.at(-1)?.status === 'queued') {
        setImmediate(() => {
          if (closing.signal.aborted) return
          try {
            service.recover()
          } catch {
            /* Durable state remains available for startup reconciliation. */
          }
        })
      }
      if (parsed.data.op === 'decide' && view.events.at(-1)?.status === 'invalidated')
        return reply.code(409).send({ code: 'invalidated' })
      return reply.send(TaskView.parse(view))
    } catch (error) {
      if (error instanceof Conflict) return reply.code(409).send({ code: 'conflict' })
      throw error
    }
  })
  app.get(taskPath + '/events', async (req, reply) => {
    const value = req.headers['last-event-id'] ?? '0'
    if (typeof value !== 'string' || !/^(0|[1-9][0-9]{0,8})$/.test(value))
      return reply.code(400).send({ code: 'invalid_cursor' })
    let cursor = Number(value)
    const snapshot = service.read()
    if (cursor > snapshot.events.length) return reply.code(409).send({ code: 'reset_cursor' })
    const disconnected = new AbortController()
    reply.raw.once('close', () => disconnected.abort())
    const signal = AbortSignal.any([closing.signal, disconnected.signal])
    async function* stream() {
      let current = snapshot
      let ticks = 0
      yield ': connected\n\n'
      while (!signal.aborted) {
        for (const entry of current.events.slice(cursor)) {
          cursor = entry.sequence
          yield frame(entry)
        }
        if (terminal(current.events.at(-1))) return
        if (++ticks % 40 === 0) yield ': heartbeat\n\n'
        try {
          await delay(250, undefined, { signal })
        } catch {
          return
        }
        if (!signal.aborted) current = service.read()
      }
    }
    return reply
      .type('text/event-stream; charset=utf-8')
      .header('X-Accel-Buffering', 'no')
      .send(Readable.from(stream()))
  })
}
