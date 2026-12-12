import { randomBytes } from 'node:crypto'
import { fileURLToPath } from 'node:url'
import Fastify from 'fastify'
import fastifyStatic from '@fastify/static'
import { ProjectId, Projection } from '@forgecrade/contracts'

import { taskRoutes, taskPath } from './task-routes.js'
import type { TaskService } from './task.js'

type ReadProject = (project: ProjectId) => Projection

// The session is a same-origin browser boundary for synthetic data on this device.
// It cannot authenticate an OS user or grant access to repositories.
export function createServer(
  read: ReadProject,
  scope: ProjectId,
  port: number,
  task?: TaskService,
) {
  const app = Fastify({ logger: false, bodyLimit: 1024, exposeHeadRoutes: false })
  const host = '127.0.0.1:' + port
  const cookie = 'forgecrade_session=' + randomBytes(32).toString('hex')
  const taskCookie = 'forgecrade_task=' + randomBytes(32).toString('hex')
  const root = fileURLToPath(new URL('../../../dist/', import.meta.url))
  app.addHook('onRequest', async (request, reply) => {
    reply
      .header('Cache-Control', 'no-store')
      .header('X-Content-Type-Options', 'nosniff')
      .header('Cross-Origin-Resource-Policy', 'same-origin')
      .header('Referrer-Policy', 'no-referrer')
      .header(
        'Content-Security-Policy',
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'",
      )
    const { origin } = request.headers
    const site = request.headers['sec-fetch-site']
    if (
      request.headers.host !== host ||
      (origin !== undefined && origin !== 'http://' + host) ||
      (site !== undefined && site !== 'same-origin' && site !== 'none')
    ) {
      return reply.code(403).send({ code: 'forbidden' })
    }
    if (task && request.method === 'POST' && request.url === taskPath) {
      if (
        origin !== 'http://' + host ||
        site !== 'same-origin' ||
        request.headers['x-forgecrade'] !== 'task-v1' ||
        request.headers['content-type'] !== 'application/json'
      )
        return reply.code(403).send({ code: 'forbidden' })
      return
    }
    if (request.method !== 'GET' && request.method !== 'HEAD')
      return reply.code(405).send({ code: 'read_only' })
  })
  app.setErrorHandler((error, _request, reply) => {
    if (
      error instanceof Error &&
      'statusCode' in error &&
      (error.statusCode === 400 || error.statusCode === 413)
    )
      return reply.code(error.statusCode).send({ code: 'invalid_request' })
    return reply.code(500).send({ code: 'unavailable' })
  })
  app.setNotFoundHandler((_request, reply) => reply.code(404).send({ code: 'not_found' }))
  app.register(fastifyStatic, { root, serve: false })
  app.get<{ Params: { file: string } }>('/assets/:file', (request, reply) => {
    const { file } = request.params
    if (!/^[a-zA-Z0-9_-]+\.(js|css|woff2?)$/.test(file)) return reply.callNotFound()
    return reply.sendFile('assets/' + file)
  })
  for (const name of [
    'mark.svg',
    'factory.webp',
    'factory-small.webp',
    'licenses/bundle.json',
    'licenses/ibm-plex-mono.txt',
    'licenses/newsreader.txt',
    'licenses/geist.txt',
    'licenses/shadcn.txt',
    'licenses/tailwindcss.txt',
  ]) {
    app.get('/' + name, (_request, reply) => reply.sendFile(name))
  }
  for (const path of ['/', '/app']) {
    app.get(path, (_request, reply) => reply.sendFile('index.html'))
  }
  if (task) app.register(async (routes) => taskRoutes(routes, task, taskCookie))
  for (const path of task ? ['/workspace', '/task'] : ['/workspace'])
    app.get(path, (request, reply) => {
      if (
        request.headers['sec-fetch-mode'] !== 'navigate' ||
        request.headers['sec-fetch-dest'] !== 'document'
      ) {
        return reply.code(403).send({ code: 'navigation_required' })
      }
      const session = path === '/task' ? taskCookie : cookie
      const scopePath = path === '/task' ? taskPath : '/api/'
      reply.header('Set-Cookie', session + '; HttpOnly; SameSite=Strict; Path=' + scopePath)
      return reply.sendFile('index.html')
    })
  app.get<{ Params: { project: string } }>('/api/projects/:project', (request, reply) => {
    if (!request.headers.cookie?.split(/;\s*/).includes(cookie))
      return reply.code(401).send({ code: 'session_required' })
    const target = ProjectId.safeParse(request.params.project)
    if (!target.success || target.data !== scope) return reply.callNotFound()
    const projection = Projection.parse(read(scope))
    if (projection.projectId !== scope) throw new Error('Project mismatch')
    return reply.send(projection)
  })
  return app
}
