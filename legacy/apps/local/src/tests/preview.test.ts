import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import test, { type TestContext } from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  CaseV1,
  PlanV1,
  PreviewBriefV1,
  PreviewContextV1,
  PreviewManifestV1,
  PreviewResponseV1,
} from '@forgecrade/contracts'
import { previewDigest, previewJson, previewPlan } from '@forgecrade/domain'
import { env } from '@forgecrade/runtime'
import { PreviewJournal } from '@forgecrade/store'
import { planPreview, PreviewProjects } from '../preview.js'

const cli = fileURLToPath(new URL('../cli.js', import.meta.url))
const application = fileURLToPath(new URL('../../../../', import.meta.url))
const limits = {
  maxNodes: 3,
  maxAuthors: 2,
  maxAttempts: 9,
  maxCorrections: 2,
  planningMs: 180_000,
  executionMs: 720_000,
}
const paths = [
  'cli.mjs',
  'src/select.mjs',
  'src/summary.mjs',
  'test/cli.test.mjs',
  'test/select.test.mjs',
  'test/summary.test.mjs',
]
const synthetic = {
  'cli.mjs': 'export const entry = true\n',
  'src/select.mjs': 'export const select = (jobs) => jobs\n',
  'src/summary.mjs': 'export const summary = (jobs) => jobs.length\n',
  'test/cli.test.mjs': 'throw new Error("never execute a check")\n',
  'test/select.test.mjs': 'throw new Error("never execute a check")\n',
  'test/summary.test.mjs': 'throw new Error("never execute a check")\n',
}
const gitEnv = {
  ...env,
  GIT_AUTHOR_DATE: '2026-01-01T00:00:00Z',
  GIT_COMMITTER_DATE: '2026-01-01T00:00:00Z',
}

function fixture(t: TestContext) {
  const home = mkdtempSync(join(tmpdir(), 'forge-preview-'))
  t.after(() => rmSync(home, { force: true, recursive: true }))
  const root = join(home, 'projects')
  const repo = join(root, 'Coda')
  const state = join(home, 'private')
  const database = join(state, 'preview.sqlite')
  const briefPath = join(home, 'brief.json')
  const manifestPath = join(home, 'manifest.json')
  const replyPath = join(home, 'reply.json')
  mkdirSync(repo, { recursive: true })
  function git(...args: string[]) {
    const result = spawnSync(
      '/usr/bin/git',
      ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', ...args],
      { cwd: repo, env: gitEnv, encoding: 'utf8' },
    )
    assert.equal(result.status, 0)
    return result.stdout.trimEnd()
  }
  git('init', '-q', '--template=', '--object-format=sha1', '-b', 'main')
  for (const [file, contents] of Object.entries(synthetic)) {
    const dest = join(repo, file)
    mkdirSync(dirname(dest), { recursive: true })
    writeFileSync(dest, contents)
  }
  git('add', '.')
  git('commit', '-qm', 'Fixture')
  const baseSha = git('rev-parse', 'HEAD')
  const brief = PreviewBriefV1.parse({
    version: 1,
    runId: 'status-filter',
    revision: 1,
    caseId: 'coda-status',
    project: 'Coda',
    branch: 'main',
    baseSha,
    objective: 'Filtrare lavori per stato e sommare i minuti.',
    constraints: ['Preservare stdout senza opzioni.'],
    criteria: [
      { id: 'selection', text: 'Mantenere gli ID in ordine di ingresso.' },
      { id: 'summary', text: 'Sommare i minuti filtrati.' },
      { id: 'cli', text: 'Lasciare intatto il comportamento senza opzioni.' },
    ],
  })
  const checkSentinel = join(home, 'check-effect')
  const manifest = PreviewManifestV1.parse({
    version: 1,
    profile: 'm17-preview-v1',
    caseId: brief.caseId,
    environmentDigest: previewDigest('synthetic environment'),
    suites: {
      visibleDigest: previewDigest('visible suite'),
      sealedDigest: previewDigest('sealed suite'),
    },
    files: paths.map((path) => ({ path, writable: true })),
    // If executed, either declared command leaves a measurable effect outside Git.
    checks: [
      { id: 'unit', argv: ['touch', 'check-effect'], timeoutMs: 1000 },
      { id: 'cli', argv: ['touch', 'check-effect'], timeoutMs: 2000 },
    ],
    limits,
  })
  function writeInputs(updatedBrief = brief, updatedManifest = manifest) {
    writeFileSync(briefPath, JSON.stringify(updatedBrief, null, 2))
    writeFileSync(manifestPath, JSON.stringify(updatedManifest))
    return {
      brief: updatedBrief,
      manifest: updatedManifest,
      briefDigest: previewDigest(readFileSync(briefPath)),
      suiteDigest: previewDigest(readFileSync(manifestPath)),
    }
  }
  const input = writeInputs()
  function counts() {
    const db = new DatabaseSync(database, { readOnly: true })
    try {
      return db
        .prepare('SELECT sequence FROM preview_events ORDER BY run,revision,sequence')
        .all()
        .map(({ sequence }) => sequence)
    } finally {
      db.close()
    }
  }
  function inventory() {
    return {
      index: previewDigest(readFileSync(join(repo, '.git', 'index'))),
      status: git('status', '--porcelain=v1', '-uall'),
      refs: git('show-ref'),
      objects: git('count-objects', '-v'),
      worktrees: git('worktree', 'list', '--porcelain'),
      files: Object.keys(synthetic).map((path) => previewDigest(readFileSync(join(repo, path)))),
    }
  }
  const before = inventory()
  function unchangedGitAndChecks() {
    assert.deepEqual(inventory(), before)
    assert.throws(() => readFileSync(checkSentinel), { code: 'ENOENT' })
    assert.throws(() => readFileSync(join(repo, 'check-effect')), { code: 'ENOENT' })
  }
  return {
    home,
    root,
    repo,
    state,
    database,
    briefPath,
    manifestPath,
    replyPath,
    brief,
    manifest,
    input,
    writeInputs,
    counts,
    inventory,
    unchangedGitAndChecks,
    git,
  }
}

function call(args: string[], status = 0, preload?: string) {
  const result = spawnSync(
    process.execPath,
    ['--no-warnings', ...(preload ? ['--import', preload] : []), cli, ...args],
    {
      env,
      encoding: 'utf8',
      timeout: 15_000,
    },
  )
  assert.equal(result.status, status, result.stderr || result.stdout)
  assert.equal(result.stderr, '')
  return result.stdout
}

function joinPlan(context: PreviewContextV1) {
  return PlanV1.parse({
    version: 1,
    runId: context.runId,
    revision: context.revision,
    case: context.case,
    policyDigest: context.policyDigest,
    limits: context.limits,
    nodes: [
      {
        id: 'pack-cli',
        needs: ['choose-status', 'total-minutes'],
        reads: ['src/select.mjs', 'src/summary.mjs'],
        writes: ['cli.mjs', 'test/cli.test.mjs'],
        criteria: ['cli'],
        checkIds: ['cli'],
      },
      {
        id: 'choose-status',
        needs: [],
        reads: [],
        writes: ['src/select.mjs', 'test/select.test.mjs'],
        criteria: ['selection'],
        checkIds: ['unit'],
      },
      {
        id: 'total-minutes',
        needs: [],
        reads: [],
        writes: ['src/summary.mjs', 'test/summary.test.mjs'],
        criteria: ['summary'],
        checkIds: ['unit'],
      },
    ],
  })
}

test('CLI replays identical bytes after restart and confirms only the exact preview digest', (t) => {
  const f = fixture(t)
  const { state, root, briefPath, manifestPath, replyPath } = f
  const guard = join(f.home, 'guard.mjs')
  const launchLog = join(f.home, 'unexpected-launch')
  writeFileSync(
    guard,
    `
    import children from 'node:child_process'
    import threads from 'node:worker_threads'
    import { writeFileSync } from 'node:fs'
    import { syncBuiltinESMExports } from 'node:module'
    function blocked() {
      writeFileSync(${JSON.stringify(launchLog)}, 'launch')
      throw new Error('Unexpected launch')
    }
    const original = children.execFile
    children.execFile = (file, args, ...rest) =>
      file === '/usr/bin/git' && args.some((arg) =>
        ['rev-parse', 'remote', 'show-ref', 'ls-tree', 'cat-file'].includes(arg))
        ? original(file, args, ...rest)
        : blocked()
    for (const method of ['exec', 'execSync', 'execFileSync', 'fork', 'spawn', 'spawnSync'])
      children[method] = blocked
    threads.Worker = blocked
    syncBuiltinESMExports()
  `,
  )
  const run = (args: string[], status = 0) => call(args, status, guard)
  const contextOutput = run(['plan-preview-context', root, briefPath, manifestPath])
  assert.equal(contextOutput.includes(f.home), false)
  assert.equal(contextOutput.includes('sealedDigest'), false)
  assert.equal(contextOutput.includes('never execute a check'), false)
  const packet = JSON.parse(contextOutput) as { context: unknown; contextDigest: string }
  const context = PreviewContextV1.parse(packet.context)
  assert.deepEqual(context.case, {
    version: 1,
    caseId: f.brief.caseId,
    baseSha: f.brief.baseSha,
    briefDigest: f.input.briefDigest,
    suiteDigest: f.input.suiteDigest,
    environmentDigest: f.manifest.environmentDigest,
  })
  assert.equal(context.files[0]?.digest, previewDigest(synthetic['cli.mjs']))
  const digests = {
    base: f.brief.baseSha,
    tree: f.git('rev-parse', 'HEAD^{tree}'),
    brief: context.case.briefDigest,
    suite: context.case.suiteDigest,
    environment: context.case.environmentDigest,
    policy: context.policyDigest,
    context: packet.contextDigest,
    plan: previewDigest(previewJson(joinPlan(context))),
  }
  t.diagnostic('digest-inputs=' + JSON.stringify(digests))
  // Cross-checked by hashing the synthetic Git objects and v1 byte encodings in Python.
  assert.deepEqual(digests, {
    base: 'e5526ef7a866657510a9e389bdab19b5e1766c90',
    tree: '95f9efa179642e41b1c959c4a953f0a89e28e976',
    brief: '6161d067ba5949fa209a1ca21e638f937e29213dfba12a906d51095dae2eb2de',
    suite: '88d7f07121b3ad2befb48c3902def084702a6bf44186140b0293a6ece9af7d02',
    environment: '01d64f3716b528ff5dc044bd616758f8ea92d96fcdbde2120185afccc6a73e71',
    policy: '2266d44229fb2e1da2b0b85a9f896781d9178424d64955748bac94befef8ea0e',
    context: '1572be8ba24c1734c5364cf2af6ef27b88b9e8d6cc76bb75349c4b594dd730ee',
    plan: '37a36167f8ee2577738cd6fddf37102559b6c6fdfa9ff600986f08619dc7ea15',
  })
  assert.deepEqual(context.provenance, {
    agent: 'file-peer-v1',
    template: 'preview-context-v1',
    runtime: 'local-json-v1',
    document: 'm17-preview-v1',
    prompt: 'n/a',
    modelRequested: 'n/a',
    modelObserved: 'n/a',
    reasoningRequested: 'n/a',
    reasoningObserved: 'n/a',
    skill: 'n/a',
  })

  const plan = joinPlan(context)
  writeFileSync(
    replyPath,
    JSON.stringify({
      version: 1,
      kind: 'proposal',
      contextDigest: packet.contextDigest,
      plan,
    }),
  )
  const create = ['plan-preview', state, root, briefPath, manifestPath, replyPath]
  const read = ['plan-preview-read', state, context.runId, '1']
  const fresh = run(create)
  const proposed = PreviewResponseV1.parse(JSON.parse(fresh))
  assert.equal(proposed.kind, 'proposal')
  assert.deepEqual(proposed.order, ['choose-status', 'total-minutes', 'pack-cli'])
  assert.match(proposed.planDigest, /^[0-9a-f]{64}$/)
  unlinkSync(replyPath)
  assert.equal(run(read), fresh)
  assert.equal(run(create), fresh)
  f.unchangedGitAndChecks()
  assert.deepEqual(f.counts(), [1, 2])
  const confirm = ['plan-preview-confirm', state, root, context.runId, '1']
  assert.equal(JSON.parse(run([...confirm, 'f'.repeat(64)], 2)).reason, 'digest_mismatch')
  assert.deepEqual(f.counts(), [1, 2])
  const confirmed = run([...confirm, proposed.planDigest])
  const confirmation = PreviewResponseV1.parse(JSON.parse(confirmed))
  assert.equal(confirmation.kind, 'result')
  assert.equal(confirmation.status, 'preview_confirmed')
  assert.deepEqual(JSON.parse(confirmed), {
    kind: 'result',
    status: 'preview_confirmed',
    planDigest: proposed.planDigest,
    confirmedAt: confirmation.confirmedAt,
    receipt: { ...proposed.receipt, sequence: 3, phase: 'confirmation' },
  })
  assert.equal(run([...confirm, proposed.planDigest]), confirmed)
  assert.equal(run(read), fresh)
  assert.deepEqual(f.counts(), [1, 2, 3])
  f.unchangedGitAndChecks()
  assert.throws(() => readFileSync(launchLog), { code: 'ENOENT' })
  const reopened = PreviewResponseV1.parse(JSON.parse(run(read)))
  assert.equal(reopened.kind, 'proposal')
  t.diagnostic(
    'join=3 nodes; before=' +
      proposed.planDigest +
      '; after=' +
      reopened.planDigest +
      '; preview byte-identical; forbidden launch attempts=0; check sentinel absent; Git inventory unchanged',
  )
})

test('the same planner boundary accepts a linear transfer with different IDs and criteria', async (t) => {
  const f = fixture(t)
  const brief = {
    ...f.brief,
    caseId: 'coda-owner',
    runId: 'owner-count',
    objective: 'Contare i lavori per proprietario.',
    criteria: [{ id: 'owner-counts', text: 'Contare separatamente i due stati.' }],
  }
  const parameters = f.writeInputs(brief, { ...f.manifest, caseId: brief.caseId })
  mkdirSync(f.state)
  let clockReads = 0
  const records = new PreviewJournal(f.database, 'create', () => {
    clockReads++
    return 17
  })
  t.after(() => records.close())
  const local = new PreviewProjects(f.root, application)
  let calls = 0
  const reply = await planPreview(records, local, parameters, ({ context, contextDigest }) => {
    calls++
    const plan = {
      ...joinPlan(context),
      nodes: [
        {
          id: 'owner-lookup',
          needs: [],
          reads: [],
          writes: ['src/select.mjs'],
          criteria: ['owner-counts'],
          checkIds: ['unit'],
        },
        {
          id: 'owner-counts',
          needs: ['owner-lookup'],
          reads: ['src/select.mjs'],
          writes: ['src/summary.mjs', 'cli.mjs'],
          criteria: ['owner-counts'],
          checkIds: ['cli'],
        },
      ],
    }
    return { version: 1, kind: 'proposal', contextDigest, plan }
  })
  assert.equal(reply.kind, 'proposal')
  assert.deepEqual(reply.order, ['owner-lookup', 'owner-counts'])
  assert.equal(calls, 1)
  assert.deepEqual(f.counts(), [1, 2])
  const key = { runId: brief.runId, revision: brief.revision }
  const confirmed = records.confirm(key, reply.planDigest)
  assert.equal(confirmed.kind, 'result')
  assert.equal(confirmed.status, 'preview_confirmed')
  assert.equal(confirmed.confirmedAt, 17)
  assert.deepEqual(records.confirm(key, reply.planDigest), confirmed)
  assert.equal(clockReads, 1)
  assert.deepEqual(f.counts(), [1, 2, 3])
  f.unchangedGitAndChecks()
  t.diagnostic('linear=2 nodes; check sentinels absent; Git inventory unchanged')
})

test('ambiguous request suspends with one question and resumes only as a new revision', (t) => {
  const f = fixture(t)
  const { state, root, briefPath, manifestPath, replyPath } = f
  const brief = { ...f.brief, objective: 'Voglio vedere uno stato.' }
  f.writeInputs(brief)
  function packet() {
    const { context, contextDigest } = JSON.parse(
      call(['plan-preview-context', root, briefPath, manifestPath]),
    ) as { context: unknown; contextDigest: string }
    return { context: PreviewContextV1.parse(context), contextDigest }
  }
  writeFileSync(
    replyPath,
    JSON.stringify({
      version: 1,
      kind: 'question',
      contextDigest: packet().contextDigest,
      question: 'Quali stati deve mostrare la CLI?',
    }),
  )
  const create = ['plan-preview', state, root, briefPath, manifestPath, replyPath]
  const read = ['plan-preview-read', state, brief.runId, '1']
  const question = call(create)
  const result = PreviewResponseV1.parse(JSON.parse(question))
  assert.equal(result.kind, 'question')
  assert.equal(result.status, 'needs_input')
  assert.equal(result.question, 'Quali stati deve mostrare la CLI?')
  f.writeInputs({ ...f.brief })
  assert.equal(JSON.parse(call(create, 2)).reason, 'revision_conflict')
  assert.equal(call(read), question)
  f.writeInputs({ ...f.brief, revision: 2 })
  const { context, contextDigest } = packet()
  writeFileSync(
    replyPath,
    JSON.stringify({ version: 1, kind: 'proposal', contextDigest, plan: joinPlan(context) }),
  )
  assert.equal(JSON.parse(call(create)).kind, 'proposal')
  assert.equal(call(read), question)
  assert.deepEqual(f.counts(), [1, 2, 3, 4])
  const next = PreviewResponseV1.parse(
    JSON.parse(call(['plan-preview-read', state, brief.runId, '2'])),
  )
  assert.equal(next.kind, 'proposal')
  assert.equal(next.receipt.sequence, 4)
  const { receipts } = JSON.parse(call(['plan-preview-events', state, brief.runId, '2'])) as {
    receipts: { sequence: number; revision: number; phase: string }[]
  }
  assert.deepEqual(
    receipts.map(({ sequence, revision, phase }) => [sequence, revision, phase]),
    [
      [3, 2, 'intent'],
      [4, 2, 'outcome'],
    ],
  )
  assert.deepEqual(JSON.parse(call(['plan-preview-events', state, brief.runId, '4'])).receipts, [])

  f.unchangedGitAndChecks()
})

test('hostile schema and invalid graph responses leave only intake and refusal events', async (t) => {
  const cases: { reason: string; alter: (plan: PlanV1) => unknown }[] = [
    { reason: 'invalid_reply', alter: (p) => ({ ...p, version: 2 }) },
    { reason: 'invalid_reply', alter: (p) => ({ ...p, command: 'arbitrary' }) },
    {
      reason: 'invalid_reply',
      alter: (p) => ({ ...p, nodes: [...p.nodes.slice(0, 2), p.nodes[1]] }),
    },
    {
      reason: 'invalid_reply',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, reads: ['../outside'] })) }),
    },
    {
      reason: 'invalid_reply',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, reads: ['src/*'] })) }),
    },
    {
      reason: 'file_scope',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, reads: ['outside.mjs'] })) }),
    },
    {
      reason: 'check_scope',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, checkIds: ['shell'] })) }),
    },
    {
      reason: 'missing_predecessor',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, needs: ['unknown'] })) }),
    },
    {
      reason: 'cycle',
      alter: (p) => ({
        ...p,
        nodes: p.nodes.map((n) => (n.id === 'choose-status' ? { ...n, needs: ['pack-cli'] } : n)),
      }),
    },
    {
      reason: 'unordered_access',
      alter: (p) => ({
        ...p,
        nodes: p.nodes.map((n) =>
          n.id === 'total-minutes' ? { ...n, writes: ['src/select.mjs'] } : n,
        ),
      }),
    },
    {
      reason: 'unordered_access',
      alter: (p) => ({
        ...p,
        nodes: p.nodes.map((n) =>
          n.id === 'total-minutes' ? { ...n, reads: ['src/select.mjs'] } : n,
        ),
      }),
    },
    {
      reason: 'criterion_coverage',
      alter: (p) => ({ ...p, nodes: p.nodes.map((n) => ({ ...n, criteria: ['cli'] })) }),
    },
    { reason: 'budget', alter: (p) => ({ ...p, limits: { ...p.limits, maxAttempts: 4 } }) },
    { reason: 'budget', alter: (p) => ({ ...p, limits: { ...p.limits, executionMs: 2000 } }) },
    {
      reason: 'plan_binding',
      alter: (p) => ({ ...p, case: { ...p.case, baseSha: '0'.repeat(40) } }),
    },
  ]
  for (const [i, { reason, alter }] of cases.entries()) {
    await t.test(reason + ' ' + (i + 1), async (t) => {
      const f = fixture(t)
      mkdirSync(f.state)
      const records = new PreviewJournal(f.database, 'create')
      t.after(() => records.close())
      let calls = 0
      const result = await planPreview(
        records,
        new PreviewProjects(f.root, application),
        f.input,
        ({ context, contextDigest }) => {
          calls++
          return { version: 1, kind: 'proposal', contextDigest, plan: alter(joinPlan(context)) }
        },
      )
      assert.equal(result.kind, 'refusal')
      assert.equal(result.reason, reason)
      assert.equal(calls, 1)
      assert.deepEqual(f.counts(), [1, 2])
      f.unchangedGitAndChecks()
      t.diagnostic(
        'reason=' +
          reason +
          '; planner calls=1; journal events=2; check sentinels absent; Git inventory unchanged',
      )
    })
  }
})

test('strict codec rejects malformed and duplicate bindings and digests exact canonical JSON', () => {
  assert.equal(CaseV1.safeParse({ version: 2 }).success, false)
  assert.equal(PreviewBriefV1.shape.runId.safeParse('identifier\n').success, false)
  assert.equal(previewJson({ z: [9, { z: 2, a: 1 }], a: 0 }), '{"a":0,"z":[9,{"a":1,"z":2}]}')
  assert.equal(previewJson({ 2: 2, 10: 10 }), '{"10":10,"2":2}')
  assert.throws(() => previewJson({ estimate: 0.5 }))
})

test('input with duplicate JSON keys or a tracked symlink is refused before contacting the peer', (t) => {
  const f = fixture(t)
  const cmd = ['plan-preview-context', f.root, f.briefPath, f.manifestPath]
  writeFileSync(
    f.briefPath,
    JSON.stringify(f.brief).replace('"version":1', '"version":0,"version":1'),
  )
  assert.equal(JSON.parse(call(cmd, 2)).reason, 'invalid_input')
  const escaped = join(f.repo, 'src', 'external.mjs')
  symlinkSync(relative(dirname(escaped), join(f.home, 'outside.mjs')), escaped)
  f.git('add', 'src/external.mjs')
  f.git('commit', '-qm', 'Symlink fixture')
  const manifest = {
    ...f.manifest,
    files: [...f.manifest.files, { path: 'src/external.mjs', writable: true }],
  }
  f.writeInputs({ ...f.brief, baseSha: f.git('rev-parse', 'HEAD') }, manifest)
  const create = ['plan-preview', f.state, f.root, f.briefPath, f.manifestPath, f.replyPath]
  assert.equal(JSON.parse(call(create, 2)).reason, 'file_scope')
  assert.deepEqual(f.counts(), [])
})

test('stale base blocks new planning and confirmation while the stored preview remains readable', (t) => {
  const f = fixture(t)
  const { state, root, briefPath, manifestPath, replyPath } = f
  function writeProposal() {
    const packet = JSON.parse(call(['plan-preview-context', root, briefPath, manifestPath])) as {
      context: unknown
      contextDigest: string
    }
    const plan = joinPlan(PreviewContextV1.parse(packet.context))
    writeFileSync(
      replyPath,
      JSON.stringify({
        version: 1,
        kind: 'proposal',
        contextDigest: packet.contextDigest,
        plan,
      }),
    )
  }
  writeProposal()
  const create = ['plan-preview', state, root, briefPath, manifestPath, replyPath]
  const read = ['plan-preview-read', state, f.brief.runId, '1']
  const status = ['plan-preview-status', state, f.brief.runId, '1']
  const fresh = call(create)
  const response = PreviewResponseV1.parse(JSON.parse(fresh))
  assert.equal(response.kind, 'proposal')
  const confirm = ['plan-preview-confirm', state, root, f.brief.runId, '1', response.planDigest]
  const proof = call(confirm)
  f.git('commit', '--allow-empty', '-qm', 'Advance synthetic branch')
  const after = f.inventory()
  unlinkSync(replyPath)
  assert.equal(JSON.parse(call(create, 2)).reason, 'base_drift')
  assert.equal(JSON.parse(call(confirm, 2)).reason, 'base_drift')
  assert.equal(call(status), proof)
  assert.equal(call(read), fresh)
  f.writeInputs({ ...f.brief, revision: 2, baseSha: f.git('rev-parse', 'HEAD') })
  writeProposal()
  assert.equal(JSON.parse(call(create)).receipt.sequence, 5)
  assert.equal(call(status), proof)
  assert.equal(call(read), fresh)
  assert.deepEqual(f.counts(), [1, 2, 3, 4, 5])
  assert.deepEqual(f.inventory(), after)
  t.diagnostic(
    'drift: historical confirmation and preview preserved; fresh confirmation refused; Git inventory unchanged by CLI',
  )
})

test('restart refuses incompatible journal data without reaching Git or the peer', async (t) => {
  const f = fixture(t)
  mkdirSync(f.state)
  const records = new PreviewJournal(f.database, 'create')
  const intent = await new PreviewProjects(f.root, application).context(
    f.input,
    AbortSignal.timeout(10_000),
  )
  try {
    assert.equal(records.reserve(intent), true)
    const result = previewPlan(joinPlan(intent.context), intent.context)
    records.finish({ runId: f.brief.runId, revision: f.brief.revision }, result)
  } finally {
    records.close()
  }
  const db = new DatabaseSync(f.database)
  try {
    const trigger = db
      .prepare("SELECT sql FROM sqlite_schema WHERE name='preview_immutable_update'")
      .get()?.sql
    assert.ok(typeof trigger === 'string')
    db.exec('DROP TRIGGER preview_immutable_update')
    const body = previewJson({ ...intent, version: 2 })
    db.prepare('UPDATE preview_events SET body=?, hash=? WHERE sequence=1').run(
      body,
      previewDigest(body),
    )
    db.exec(trigger)
  } finally {
    db.close()
  }
  const read = ['plan-preview-read', f.state, f.brief.runId, '1']
  assert.deepEqual(JSON.parse(call(read, 2)), {
    kind: 'refusal',
    reason: 'incompatible_replay',
    receipt: null,
  })
  assert.deepEqual(f.counts(), [1, 2])
  f.unchangedGitAndChecks()
})

test('an unfinished intent survives restart and never calls a replacement peer for the same key', async (t) => {
  const f = fixture(t)
  const local = new PreviewProjects(f.root, application)
  mkdirSync(f.state)
  const first = new PreviewJournal(f.database, 'create')
  try {
    const intent = await local.context(f.input, AbortSignal.timeout(10_000))
    assert.equal(first.reserve(intent), true)
  } finally {
    first.close()
  }
  const read = ['plan-preview-read', f.state, f.brief.runId, '1']
  const paused = call(read, 2)
  assert.equal(JSON.parse(paused).reason, 'planning_pending')
  const second = new PreviewJournal(f.database, 'create')
  t.after(() => second.close())
  const response = await planPreview(second, local, f.input, () => {
    assert.fail('Unexpected peer retry')
  })
  assert.deepEqual(response, JSON.parse(paused))
  assert.deepEqual(f.counts(), [1])
  f.unchangedGitAndChecks()
})

test('rejects a response to a different context before committing any proposal', async (t) => {
  const f = fixture(t)
  mkdirSync(f.state)
  const records = new PreviewJournal(f.database, 'create')
  t.after(() => records.close())
  const result = await planPreview(
    records,
    new PreviewProjects(f.root, application),
    f.input,
    ({ context }) => ({
      version: 1,
      kind: 'proposal',
      contextDigest: 'a'.repeat(64),
      plan: joinPlan(context),
    }),
  )
  assert.equal(result.kind, 'refusal')
  assert.equal(result.reason, 'context_mismatch')
  assert.deepEqual(f.counts(), [1, 2])
  f.unchangedGitAndChecks()
})

test('a peer that never returns reaches the planning deadline and the recorded refusal replays', async (t) => {
  const f = fixture(t)
  const parameters = f.writeInputs(f.brief, {
    ...f.manifest,
    limits: { ...limits, planningMs: 1200 },
  })
  mkdirSync(f.state)
  const records = new PreviewJournal(f.database, 'create')
  t.after(() => records.close())
  let observedSignal: AbortSignal | undefined
  let cancelled = false
  const deadline = new AbortController()
  const result = await planPreview(
    records,
    new PreviewProjects(f.root, application),
    parameters,
    (_packet, signal) => {
      observedSignal = signal
      queueMicrotask(() => deadline.abort())
      return new Promise<never>(() => undefined)
    },
    {
      now: () => 0,
      deadline(ms) {
        assert.equal(ms, 1200)
        return {
          signal: deadline.signal,
          cancel: () => {
            cancelled = true
          },
        }
      },
    },
  )
  assert.equal(observedSignal, deadline.signal)
  assert.equal(observedSignal?.aborted, true)
  assert.equal(cancelled, true)
  assert.equal(result.kind, 'refusal')
  assert.equal(result.reason, 'planning_timeout')
  assert.deepEqual(result, JSON.parse(call(['plan-preview-read', f.state, f.brief.runId, '1'], 2)))
  assert.deepEqual(f.counts(), [1, 2])
  f.unchangedGitAndChecks()
})

test('missing or altered preview table is an incompatible JSON replay in every CLI mode', (t) => {
  const f = fixture(t)
  mkdirSync(f.state)
  new PreviewJournal(f.database, 'create').close()
  const db = new DatabaseSync(f.database)
  try {
    const expected = { kind: 'refusal', reason: 'incompatible_replay', receipt: null }
    const read = ['plan-preview-read', f.state, f.brief.runId, '1']
    db.exec('PRAGMA user_version=1')
    assert.deepEqual(JSON.parse(call(read, 2)), expected)
    db.exec('PRAGMA user_version=2')
    db.exec('ALTER TABLE preview_events ADD COLUMN incompatible TEXT')
    assert.deepEqual(JSON.parse(call(read, 2)), expected)
    db.exec('DROP TABLE preview_events')
    for (const command of [
      ['plan-preview-read', f.state, f.brief.runId, '1'],
      ['plan-preview-status', f.state, f.brief.runId, '1'],
      ['plan-preview-events', f.state, f.brief.runId, '0'],
      ['plan-preview-confirm', f.state, f.root, f.brief.runId, '1', 'a'.repeat(64)],
      ['plan-preview', f.state, f.root, f.briefPath, f.manifestPath, f.replyPath],
    ])
      assert.deepEqual(JSON.parse(call(command, 2)), expected)
  } finally {
    db.close()
  }
  f.unchangedGitAndChecks()
})

test('two overlapping intakes on real SQLite invoke one held peer and append one event pair', async (t) => {
  const f = fixture(t)
  mkdirSync(f.state)
  const first = new PreviewJournal(f.database, 'create')
  const second = new PreviewJournal(f.database, 'create')
  t.after(() => {
    second.close()
    first.close()
  })
  const local = new PreviewProjects(f.root, application)
  let enter = () => {}
  let release = () => {}
  const started = new Promise<void>((resolve) => {
    enter = resolve
  })
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  let calls = 0
  const winner = planPreview(first, local, f.input, async ({ context, contextDigest }) => {
    calls++
    enter()
    await held
    return { version: 1, kind: 'proposal', contextDigest, plan: joinPlan(context) }
  })
  try {
    await Promise.race([started, winner.then(() => assert.fail('Peer never entered'))])
    const duplicate = await planPreview(second, local, f.input, () => {
      calls++
      assert.fail('Duplicate invoked a peer')
    })
    assert.deepEqual(f.counts(), [1])
    assert.equal(duplicate.kind, 'refusal')
    assert.equal(duplicate.reason, 'planning_pending')
    assert.equal(duplicate.receipt?.sequence, 1)
  } finally {
    release()
    await winner
  }
  assert.equal(calls, 1)
  assert.equal((await winner).kind, 'proposal')
  assert.deepEqual(f.counts(), [1, 2])
  f.unchangedGitAndChecks()
})

function moveSequence(database: string, from: number, to: number) {
  const db = new DatabaseSync(database)
  try {
    const trigger = db
      .prepare("SELECT sql FROM sqlite_schema WHERE name='preview_immutable_update'")
      .get()?.sql
    assert.ok(typeof trigger === 'string')
    db.exec('BEGIN IMMEDIATE')
    db.exec('DROP TRIGGER preview_immutable_update')
    assert.equal(
      db.prepare('UPDATE preview_events SET sequence=? WHERE sequence=?').run(to, from).changes,
      1,
    )
    db.exec(trigger)
    db.exec('COMMIT')
  } finally {
    db.close()
  }
}

test('a run-wide sequence gap blocks all preview CLI replay and mutation paths', async (t) => {
  const f = fixture(t)
  const run = f.brief.runId
  const key = { runId: run, revision: 1 }
  const local = new PreviewProjects(f.root, application)
  mkdirSync(f.state)
  const journal = new PreviewJournal(f.database, 'create')
  const outcome = await planPreview(journal, local, f.input, ({ context, contextDigest }) => ({
    version: 1,
    kind: 'proposal',
    contextDigest,
    plan: joinPlan(context),
  }))
  journal.close()
  assert.equal(outcome.kind, 'proposal')
  moveSequence(f.database, 2, 3)
  const expected = { kind: 'refusal', reason: 'incompatible_replay', receipt: null }

  for (const command of [
    ['plan-preview-read', f.state, run, '1'],
    ['plan-preview-status', f.state, run, '1'],
    ['plan-preview-events', f.state, run, '0'],
    ['plan-preview-events', f.state, run, '3'],
    ['plan-preview', f.state, f.root, f.briefPath, f.manifestPath, f.replyPath],
    ['plan-preview-confirm', f.state, f.root, run, '1', outcome.planDigest],
  ]) {
    await t.test(
      command[0] === 'plan-preview-events'
        ? command[0] + ' after ' + command[3]
        : (command[0] ?? ''),
      () => {
        assert.deepEqual(JSON.parse(call(command, 2)), expected)
        assert.deepEqual(f.counts(), [1, 3])
        f.unchangedGitAndChecks()
      },
    )
  }
  const direct = new PreviewJournal(f.database, 'create')
  try {
    let peerCalls = 0
    const next = f.writeInputs({ ...f.brief, revision: 2 })
    await assert.rejects(
      planPreview(direct, local, next, () => {
        peerCalls++
        assert.fail('Unexpected peer call')
      }),
      { message: 'incompatible_replay' },
    )
    assert.equal(peerCalls, 0)
    assert.throws(() => direct.lookup(key), { message: 'incompatible_replay' })
    assert.deepEqual(f.counts(), [1, 3])
    t.diagnostic('gap: new peer calls=0; appended events=0')
  } finally {
    direct.close()
  }
})

test('interleaved revisions remain readable and outcomes cannot settle across a later run gap', async (t) => {
  const f = fixture(t)
  const first = { runId: f.brief.runId, revision: 1 }
  const second = { ...first, revision: 2 }
  const local = new PreviewProjects(f.root, application)
  const one = await local.context(f.input, AbortSignal.timeout(10_000))
  const two = await local.context(
    f.writeInputs({ ...f.brief, revision: 2 }),
    AbortSignal.timeout(10_000),
  )
  mkdirSync(f.state)
  const records = new PreviewJournal(f.database, 'create')
  t.after(() => records.close())
  assert.equal(records.reserve(one), true)
  assert.equal(records.reserve(two), true)
  const proposed = records.finish(second, previewPlan(joinPlan(two.context), two.context))
  assert.equal(proposed.kind, 'proposal')
  assert.equal(proposed.receipt.sequence, 3)
  const pending = records.response(first)
  assert.equal(pending.kind, 'refusal')
  assert.equal(pending.reason, 'planning_pending')
  assert.equal(pending.receipt?.sequence, 1)
  const page = records.events(first.runId, 0)
  assert.equal(page.kind, 'result')
  assert.equal(page.status, 'preview_events')
  assert.deepEqual(
    page.receipts.map(({ revision, sequence }) => [revision, sequence]),
    [
      [1, 1],
      [2, 2],
      [2, 3],
    ],
  )

  const completed = records.finish(first, previewPlan(joinPlan(one.context), one.context))
  assert.equal(completed.kind, 'proposal')
  assert.equal(completed.receipt.sequence, 4)
  const three = await local.context(
    f.writeInputs({ ...f.brief, revision: 3 }),
    AbortSignal.timeout(10_000),
  )
  assert.equal(records.reserve(three), true)

  moveSequence(f.database, 4, 6)
  assert.throws(
    () =>
      records.finish(
        { ...first, revision: 3 },
        previewPlan(joinPlan(three.context), three.context),
      ),
    { message: 'incompatible_replay' },
  )
  assert.deepEqual(f.counts(), [1, 6, 2, 3, 5])
  f.unchangedGitAndChecks()
})

test('SQLite writer contention is a retryable CLI refusal with no implicit retry or journal write', async (t) => {
  const f = fixture(t)
  const run = f.brief.runId
  mkdirSync(f.state)
  const records = new PreviewJournal(f.database, 'create')
  const proposed = await planPreview(
    records,
    new PreviewProjects(f.root, application),
    f.input,
    ({ context, contextDigest }) => ({
      version: 1,
      kind: 'proposal',
      contextDigest,
      plan: joinPlan(context),
    }),
  )
  records.close()
  assert.equal(proposed.kind, 'proposal')

  const preload = join(f.home, 'sqlite-attempts.mjs')
  const launchLog = join(f.home, 'sqlite-attempts')
  writeFileSync(
    preload,
    `
    import { DatabaseSync } from 'node:sqlite'
    import { appendFileSync } from 'node:fs'
    const original = DatabaseSync.prototype.exec
    DatabaseSync.prototype.exec = function (sql) {
      if (sql === 'BEGIN IMMEDIATE') appendFileSync(${JSON.stringify(launchLog)}, 'begin\\n')
      return original.call(this, sql)
    }
  `,
  )
  const writer = new DatabaseSync(f.database)
  const confirm = ['plan-preview-confirm', f.state, f.root, run, '1', proposed.planDigest]
  const intake = ['plan-preview', f.state, f.root, f.briefPath, f.manifestPath, f.replyPath]
  try {
    writer.exec('BEGIN IMMEDIATE')
    for (const args of [intake, confirm]) {
      await t.test(args[0] ?? '', () => {
        writeFileSync(launchLog, '')
        const started = performance.now()
        assert.deepEqual(JSON.parse(call(args, 75, preload)), {
          kind: 'refusal',
          reason: 'journal_busy',
          receipt: null,
        })
        assert.equal(readFileSync(launchLog, 'utf8'), 'begin\n')
        t.diagnostic(
          'journal_busy; immediate attempts=1; elapsed=' +
            Math.round(performance.now() - started) +
            'ms',
        )
        assert.deepEqual(f.counts(), [1, 2])
        f.unchangedGitAndChecks()
      })
    }
  } finally {
    writer.exec('ROLLBACK')
    writer.close()
  }
  assert.deepEqual(f.counts(), [1, 2])
  assert.equal(JSON.parse(call(confirm)).receipt.sequence, 3)
  f.unchangedGitAndChecks()
})
