import { z } from 'zod'

// Configure before constructing any schema. The eval probe itself violates the gateway CSP.
z.config({ jitless: true })
export { z }

export const approvalLifetimeMs = 15 * 60 * 1000
export const Binding = z.strictObject({
  threadId: z.string().regex(/^mcp:[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/),
  // T3 may embed a percent-encoded thread identifier in the run ID. Keep it opaque.
  runtimeRunId: z
    .string()
    .max(128)
    .regex(/^[A-Za-z0-9](?:[A-Za-z0-9._:-]|%[0-9a-fA-F]{2})*$/),
})
export type Binding = z.infer<typeof Binding>
