import type { FastifyInstance, FastifySchema } from 'fastify'
import { z } from 'zod'
import {
  IntakeCommand,
  LocalId,
  Registration,
  ProjectList,
  ProjectView,
  RegistryEntry,
  RestoreReport,
  SnapshotRequest,
} from '@forgecrade/contracts'
import type { Projects } from './projects.js'

export const projectsPath = '/api/beta/projects'
export function projectRoutes(app: FastifyInstance, service: Projects, cookie: string) {
  app.addHook('onRequest', async (req, reply) => {
    if (!req.headers.cookie?.split(/;\s*/).includes(cookie))
      return reply.code(401).send({ code: 'session_required' })
    if (req.url.includes('?')) return reply.code(400).send({ code: 'invalid_query' })
  })
  const schema = (type: z.ZodType): FastifySchema => ({
    response: { 200: z.toJSONSchema(type, { target: 'draft-7' }) },
  })
  app.get(projectsPath, { schema: schema(ProjectList) }, async () =>
    ProjectList.parse(service.list()),
  )
  app.post(projectsPath, { schema: schema(RegistryEntry) }, async (req, reply) => {
    const parsed = Registration.safeParse(req.body)
    if (!parsed.success) return reply.code(400).send({ code: 'invalid_repository' })
    try {
      return RegistryEntry.parse(await service.register(parsed.data))
    } catch {
      return reply.code(409).send({ code: 'registration_failed' })
    }
  })
  app.post(
    projectsPath + '/history/restore',
    { schema: schema(RestoreReport), bodyLimit: 256 },
    async (req, reply) => {
      const cmd = SnapshotRequest.safeParse(req.body)
      if (!cmd.success) return reply.code(400).send({ code: 'invalid_digest' })
      try {
        return await service.restore(cmd.data)
      } catch {
        return reply.code(409).send({ code: 'restore_unconfirmed' })
      }
    },
  )
  const path = projectsPath + '/:id'
  const detail = schema(ProjectView)
  app.get<{ Params: { id: string } }>(path, { schema: detail }, async (req, reply) => {
    try {
      return await service.read(LocalId.parse(req.params.id))
    } catch {
      return reply.code(404).send({ code: 'project_unavailable' })
    }
  })
  app.post<{ Params: { id: string } }>(
    path,
    { schema: detail, bodyLimit: 49152 },
    async (req, reply) => {
      const cmd = IntakeCommand.safeParse(req.body)
      if (!cmd.success) return reply.code(400).send({ code: 'invalid_command' })
      if (cmd.data.project !== req.params.id)
        return reply.code(409).send({ code: 'scope_mismatch' })
      try {
        return await service.command(req.params.id, cmd.data)
      } catch {
        return reply.code(409).send({ code: 'check_state' })
      }
    },
  )
}
