import { projectRoutes, projectsPath } from './project-routes.js'
import { readFileSync } from 'node:fs'
import { randomBytes } from 'node:crypto'
import { fileURLToPath } from 'node:url'
import Fastify, { type FastifySchema } from 'fastify'
import fastifyStatic from '@fastify/static'
import { z } from 'zod'
import {
  Dashboard,
  DashboardStart,
  FormatCommand,
  IntegrationDecision,
  ProjectId,
  Projection,
} from '@forgecrade/contracts'

import { Conflict } from '@forgecrade/domain'
import type { dashboard } from './dashboard.js'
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
  beta?: ReturnType<typeof dashboard>,
  minutes?: import('./format.js').FormatService,
  projects?: import('./projects.js').Projects,
  pilot = false,
) {
  const app = Fastify({ logger: false, bodyLimit: 1024, exposeHeadRoutes: false })
  const host = '127.0.0.1:' + port
  const cookie = 'forgecrade_session=' + randomBytes(32).toString('hex')
  const taskCookie = 'forgecrade_task=' + randomBytes(32).toString('hex')
  const betaPath = '/api/beta'
  const betaCookie = 'forgecrade_beta=' + randomBytes(32).toString('hex')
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
    const writeScope =
      projects && (request.url === projectsPath || request.url.startsWith(projectsPath + '/'))
        ? 'projects-v1'
        : task && request.url === taskPath
          ? 'task-v1'
          : beta && request.url === betaPath
            ? 'invoice-v1'
            : null
    if (writeScope && request.method === 'POST') {
      if (
        origin !== 'http://' + host ||
        site !== 'same-origin' ||
        request.headers['x-forgecrade'] !== writeScope ||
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
  app.get('/app', (_request, reply) => reply.sendFile('index.html'))
  app.get('/', (_request, reply) => {
    if (!beta) return reply.sendFile('index.html')
    const html = readFileSync(root + 'index.html', 'utf8')
    return reply.type('text/html').send(html.replace('<html ', '<html data-beta="local" '))
  })
  if (beta)
    app.register(async (routes) => {
      routes.addHook('onRequest', async (request, reply) => {
        if (!request.headers.cookie?.split(/;\s*/).includes(betaCookie))
          return reply.code(401).send({ code: 'session_required' })
        if (request.url !== betaPath) return reply.code(400).send({ code: 'invalid_query' })
      })
      const schema: FastifySchema = {
        response: { 200: z.toJSONSchema(Dashboard, { target: 'draft-7' }) },
      }
      const snapshot = async (signal: AbortSignal) =>
        Dashboard.parse({
          ...(await beta.read(signal)),
          ...(minutes && { minutes: minutes.view() }),
          ...(projects && { projectsEnabled: true }),
          ...(pilot && { pilot: true }),
        })
      routes.get(betaPath, { schema }, async (request) => snapshot(request.signal))
      if (pilot) return
      routes.post(betaPath, { schema, bodyLimit: 2048 }, async (request, reply) => {
        const format = z.strictObject({ minutes: FormatCommand }).safeParse(request.body)
        if (minutes && format.success) {
          try {
            await minutes.command(format.data.minutes)
          } catch {
            return reply.code(409).send({ code: 'conflict' })
          }
          return reply.send(await snapshot(request.signal))
        }
        const command = DashboardStart.safeParse(request.body)
        if (command.success) {
          try {
            beta.start(command.data)
          } catch (error) {
            if (error instanceof Conflict) return reply.code(409).send({ code: 'conflict' })
            throw error
          }
          return reply.send(await snapshot(request.signal))
        }
        const decision = IntegrationDecision.safeParse(request.body)
        if (!decision.success) return reply.code(400).send({ code: 'invalid_decision' })
        try {
          if (beta.decide(decision.data) === 'invalidated')
            return reply.code(409).send({ code: 'invalidated' })
        } catch (error) {
          if (error instanceof Conflict) return reply.code(409).send({ code: 'conflict' })
          throw error
        }
        return reply.send(await snapshot(request.signal))
      })
    })
  if (projects) app.register(async (routes) => projectRoutes(routes, projects, betaCookie))
  if (task) app.register(async (routes) => taskRoutes(routes, task, taskCookie))
  const pages = [{ path: '/workspace', session: cookie, scopePath: '/api/' }]
  if (task) pages.push({ path: '/task', session: taskCookie, scopePath: taskPath })
  if (beta) pages.push({ path: '/beta', session: betaCookie, scopePath: betaPath })
  for (const { path, session, scopePath } of pages)
    app.get(path, (request, reply) => {
      if (
        request.headers['sec-fetch-mode'] !== 'navigate' ||
        request.headers['sec-fetch-dest'] !== 'document'
      ) {
        return reply.code(403).send({ code: 'navigation_required' })
      }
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
