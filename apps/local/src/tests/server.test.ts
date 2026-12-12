import { z } from 'zod'
import assert from 'node:assert/strict'
import { test, type TestContext } from 'node:test'
import type { Projection } from '@forgecrade/contracts'
import { createServer } from '../server.js'
import { project } from '../service.js'

const host = '127.0.0.1:4317'
const url = '/api/projects/' + project
const view: Projection = { projectId: project, source: 'synthetic-fixture', runs: [], events: [] }
async function browser(t: TestContext, read = () => view) {
  const app = createServer(read, project, 4317)
  t.after(() => app.close())
  const response = await app.inject({
    url: '/workspace',
    headers: {
      host,
      'sec-fetch-mode': 'navigate',
      'sec-fetch-dest': 'document',
      'sec-fetch-site': 'none',
    },
  })
  assert.equal(response.statusCode, 200)
  const session = response.cookies[0]
  assert.ok(session?.httpOnly)
  assert.equal(session.sameSite, 'Strict')
  assert.equal(session.path, '/api/')
  return { app, headers: { host, cookie: session.name + '=' + session.value } }
}

test('loopback gateway authorizes only the selected project, GET only', async (t) => {
  let reads = 0
  const { app, headers } = await browser(t, () => {
    reads++
    return view
  })
  const response = await app.inject({ url, headers })
  assert.equal(response.statusCode, 200)
  assert.deepEqual(response.json(), view)
  assert.equal(response.headers['cache-control'], 'no-store')
  for (const other of [
    '/api/projects/lumen-demo',
    '/api/projects/unknown',
    '/state.sqlite',
    '/.forgecrade/state.sqlite',
  ]) {
    assert.equal((await app.inject({ url: other, headers })).statusCode, 404)
  }
  for (const method of ['POST', 'PUT', 'PATCH', 'DELETE'] as const) {
    assert.equal((await app.inject({ url, method, headers })).statusCode, 405)
  }
  assert.equal(reads, 1)
})

test('no bootstrap via subrequests, wrong host, origin, cookie or previous server session', async (t) => {
  const { app, headers } = await browser(t)
  const other = await browser(t)
  assert.equal((await app.inject({ url: '/workspace', headers: { host } })).statusCode, 403)
  for (const override of [
    { host: 'localhost:4317' },
    { origin: 'https://example.invalid' },
    { 'sec-fetch-site': 'cross-site' },
  ]) {
    assert.equal((await app.inject({ url, headers: { ...headers, ...override } })).statusCode, 403)
  }
  for (const params of [{ host }, { host, cookie: 'wrong=value' }, other.headers]) {
    assert.equal((await app.inject({ url, headers: params })).statusCode, 401)
  }
})

test('scope mismatch and internal errors never disclose records or diagnostics', async (t) => {
  for (const reader of [
    () => ({ ...view, projectId: 'lumen-demo' as const }),
    () => {
      throw new Error('synthetic diagnostic')
    },
  ]) {
    const { app, headers } = await browser(t, reader)
    const result = await app.inject({ url, headers })
    assert.equal(result.statusCode, 500)
    assert.deepEqual(result.json(), { code: 'unavailable' })
  }
})

test('only known licenses are served and bundled JS notices include Zod', async (t) => {
  const { app } = await browser(t)
  for (const file of ['geist', 'ibm-plex-mono', 'newsreader', 'shadcn', 'tailwindcss']) {
    const response = await app.inject({ url: '/licenses/' + file + '.txt', headers: { host } })
    assert.equal(response.statusCode, 200)
    assert.match(response.body, /Copyright/i)
  }
  const response = await app.inject({ url: '/licenses/bundle.json', headers: { host } })
  assert.equal(response.statusCode, 200)
  const notices = z
    .array(
      z.object({
        name: z.string().min(1),
        version: z.string().min(1),
        identifier: z.string().min(1),
        text: z.string().trim().min(1),
      }),
    )
    .parse(response.json())
  for (const name of [
    'zod',
    'react',
    'react-dom',
    'lucide-react',
    '@radix-ui/react-dialog',
    'tailwind-merge',
  ]) {
    assert.ok(
      notices.some((notice) => notice.name === name),
      name,
    )
  }
  const zod = notices.find((notice) => notice.name === 'zod')
  assert.ok(zod)
  assert.equal(zod.identifier, 'MIT')
  assert.match(zod.text, /Colin McDonnell/)
  assert.match(zod.text, /Permission is hereby granted/)
  assert.equal(
    (await app.inject({ url: '/licenses/other.txt', headers: { host } })).statusCode,
    404,
  )
})
