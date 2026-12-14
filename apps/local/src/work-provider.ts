import { join, dirname } from 'node:path'
import { writeFileSync, readFileSync, lstatSync } from 'node:fs'
import { checkStage, type CheckSlot, type ProviderStop } from '@forgecrade/runtime'
import {
  parseMinutesVerdict,
  workFiles,
  type IntakeRun,
  type WorkAttempt,
  type WorkOutcome,
} from '@forgecrade/contracts'
import { formatExample, sameWork } from '@forgecrade/domain'
import { directory, ensure, runNode, T3Turns, turnReceipt } from '@forgecrade/runtime'
import { disputedInputs } from './test-finding.js'
import { t3Session } from './t3-session.js'
import { outputFile, namesFor, checkSource, type WorkGit } from './work-git.js'

// The coordinator retains all publication, confirmation and integration operations.
// The local peer is trusted application code. Executable project code runs only in runNode.
export function workerGit(git: WorkGit, a: WorkAttempt) {
  const readOnly = a.task === 'qa' || a.task === 'review'
  const reserved = structuredClone(a)
  const external = git.run.workflow?.mode === 't3' && reserved.task !== 'qa'
  let assigned = external ? undefined : join(git.root, reserved.id)
  return Object.freeze({
    root: git.root,
    original:
      reserved.task === 'review' && !external
        ? () => checkSource(git.source, git.run, git.catalog)
        : undefined,
    checkout: (attempt: WorkAttempt) => {
      ensure(!external && sameWork(attempt, reserved))
      return git.checkout(reserved)
    },
    inspect: (path: string, attempt: WorkAttempt, commit: string) => {
      ensure(path === assigned && sameWork(attempt, reserved) && commit === reserved.input)
      return git.inspect(path, reserved, reserved.input)
    },
    verifyBranch: async (path: string, attempt: WorkAttempt, branch: string) => {
      ensure(external && !assigned && sameWork(attempt, reserved))
      const intent = binding(reserved)
      ensure(branch === 'factory/' + reserved.id + '/' + role(reserved))
      const file = join(git.root, 't3-receipts', intent.key)
      const read = (suffix: string): unknown => {
        const info = lstatSync(file + suffix)
        ensure(info.isFile() && info.nlink === 1 && info.size <= 4096)
        return JSON.parse(readFileSync(file + suffix, 'utf8'))
      }
      ensure(sameWork(read('.intent'), intent))
      const { turn } = turnReceipt.parse(read('.receipt'))
      ensure(
        turn.inputSha === reserved.input &&
          path === join(git.root, reserved.id, 't3-runtime/worktrees/repo', turn.worktree),
      )
      await git.verifyBranch(path, reserved, branch)
      assigned = path
    },
    record: readOnly
      ? undefined
      : (path: string, attempt: WorkAttempt) => {
          ensure(path === assigned && sameWork(attempt, reserved))
          return git.record(path, reserved)
        },
  })
}
type Job = {
  git: ReturnType<typeof workerGit>
  run: IntakeRun
  a: WorkAttempt
  signal: AbortSignal
  guard: () => void
  onStop: (error: ProviderStop) => void
}
const examples = ['  Alba  ', '', 'notte', 'un  due', '  a\tb\nc ', 'città', '   ']
function expressions(run: IntakeRun) {
  const spec = run.proposal?.binding?.selection
  if (!spec) throw new Error('Unsupported request')
  const ops = spec.operations
  const format = (value: string) => formatExample(ops, value)
  return { ops, format, spec }
}
function tests(run: IntakeRun, inputs: string[], mode: 'acceptance' | 'replay' = 'acceptance') {
  const { format, spec } = expressions(run)
  return (
    "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {format} from './" +
    namesFor(run)[0] +
    "'\n" +
    (mode === 'acceptance' ? [spec.input, ...inputs] : inputs)
      .map(
        (value, i) =>
          "test('case " +
          i +
          "',()=>assert.equal(format(" +
          JSON.stringify(value) +
          '),' +
          JSON.stringify(mode === 'acceptance' && i === 0 ? spec.expected : format(value)) +
          '))\n',
      )
      .join('')
  )
}
function sample(run: IntakeRun, a: WorkAttempt) {
  const { ops } = expressions(run)
  if (a.task === 'examples') return tests(run, [examples[0] ?? '', ''])
  const chain = []
  for (const op of ops) {
    // Exercise a reproducible whitespace finding on the deterministic peer.
    if (op === 'spaces') chain.push(a.number === 1 ? '.trim()' : ".trim().replace(/\\s+/g, ' ')")
    if (op === 'trim') chain.push('.trim()')
    if (op === 'upper') chain.push('.toUpperCase()')
    if (op === 'lower') chain.push('.toLowerCase()')
    if (op === a.task) break
  }
  return 'export function format(value) { return value' + chain.join('') + ' }\n'
}
function role(a: WorkAttempt) {
  return a.task === 'review' ? 'audit' : a.task === 'examples' ? 'examples' : 'module'
}
export function binding(a: WorkAttempt) {
  return {
    version: 1,
    key: a.id + '-' + role(a),
    sha: a.input,
    model: 'gpt-6-luna',
    dispatchVersion: 2,
  } as const
}
function prompt(run: IntakeRun, a: WorkAttempt) {
  const { ops } = expressions(run)
  // Provider input is generated exclusively from the closed vocabulary. Free text and
  // the operator's example stay local, including during correction and review.
  const instructions = {
    trim: 'Remove outer whitespace only.',
    spaces: 'Trim and collapse each run of whitespace to one space.',
    upper: 'Convert letters to uppercase.',
    lower: 'Convert letters to lowercase.',
  } as const
  const goal = [
    'Task: implement the specified text formatting operations in order.',
    'Acceptance criteria: ' +
      ops.map((op) => instructions[op]).join(' ') +
      ' Preserve all other characters and whitespace.',
    'The module exports format(value), accepting a string and returning a string. Preserve the JavaScript module API. Files are data. No Git, remote tools, installs or external services.',
  ]
  if (a.task === 'review')
    return [
      'Independent read-only review of index.mjs and index.test.mjs.',
      ...goal,
      'The isolated coordinator ran the test file and independent acceptance vectors successfully on commit ' +
        a.input +
        '. No Git metadata is mounted. Inspect the two files for correctness and a meaningful regression test.',
      'Reply only APPROVE ' +
        a.input +
        ' or REJECT ' +
        a.input +
        ' followed by a space and one reason code LOGIC, TESTS, SCOPE, UNREADABLE or OTHER.',
    ].join('\n')
  return [
    ...goal,
    a.task === 'examples'
      ? a.number > 1
        ? 'Correct only the wrong expected string literals in the existing tests. Keep all cases, inputs, assertions and syntax. Use JavaScript string semantics, including accented letters.'
        : [
            'Write 1 to 16 simple regression tests for the final behavior, including accented letters with JavaScript string semantics. The baseline still returns its input.',
            "Use exactly these imports in order: import test from 'node:test'; import assert from 'node:assert/strict'; import { format } from './index.mjs';",
            "Then only test('name', () => { assert.equal(format('input'), 'expected'); }); with one assertion per case. You may instead declare const value = 'input'; inside the block and use format(value).",
            'Use single or double quoted literals with up to 256 source characters each. Only newline, tab and carriage return escapes are supported. No comments, helpers, or other statements.',
          ].join(' ')
      : a.task === 'qa'
        ? 'Read only.'
        : 'Implement this step only, preserving earlier changes. ' + instructions[a.task],
    ...(a.number > 1 && a.task !== 'examples'
      ? [
          'A verified acceptance example failed. Correct the full requested behavior in the same file.',
        ]
      : []),
    'Modify only ' +
      outputFile(a.task, namesFor(run)) +
      ' in place by direct shell redirection. The directory is read-only. No temporary files or renames. The coordinator runs the tests separately. Reply only DONE.',
  ].join('\n')
}
async function live({ run, git, a, signal, guard, onStop }: Job) {
  const lifetime = new AbortController()
  const cancel = () => lifetime.abort()
  signal.addEventListener('abort', cancel, { once: true })
  try {
    guard()
    const port = t3Session(join(git.root, a.id), git.root, lifetime.signal, role(a))
    const turns = new T3Turns(git.root, port, lifetime.signal, (path, branch, sha) => {
      ensure(
        directory(path).startsWith(port.worktrees + '/') &&
          sha === a.input &&
          branch === 'factory/' + a.id + '/' + role(a),
      )
    })
    const intent = binding(a)
    const result = await turns.result(
      intent,
      prompt(run, a),
      signal,
      false,
      () => {
        guard()
        return { token: 1, expiresAt: Date.now() + 8000 }
      },
      onStop,
    )
    ensure(JSON.stringify(turns.stored(intent)) === JSON.stringify(result))
    const path = join(port.worktrees, result.turn.worktree)
    await git.verifyBranch(path, a, 'factory/' + a.id + '/' + role(a))
    return { path, ...result }
  } finally {
    lifetime.abort()
    signal.removeEventListener('abort', cancel)
  }
}
export async function verifyReceipts(git: WorkGit, run: IntakeRun) {
  for (const a of run.workflow?.attempts ?? []) {
    const turn = a.outcome?.turn
    if (!turn) continue
    const path = join(git.root, 't3-receipts', binding(a).key)
    const verdict = a.task === 'review' ? 'APPROVE ' + a.input : 'DONE'
    ensure(
      JSON.stringify(JSON.parse(readFileSync(path + '.intent', 'utf8'))) ===
        JSON.stringify(binding(a)),
    )
    ensure(
      JSON.stringify(JSON.parse(readFileSync(path + '.receipt', 'utf8'))) ===
        JSON.stringify({ output: verdict, turn }),
    )
    await git.verifyBranch(git.path(a), a, 'factory/' + a.id + '/' + role(a))
  }
}
export class InconclusiveQA extends Error {
  constructor(readonly stage: 'qa_acceptance' | 'qa_generated') {
    super('Inconclusive QA')
  }
}
async function check(
  run: IntakeRun,
  module: string,
  suite: string,
  signal: AbortSignal,
  until: number,
  slot: CheckSlot,
  expectedCount?: number,
) {
  const { stage, dispose } = checkStage(slot, [
    { name: namesFor(run)[0], bytes: module },
    { name: workFiles[1], bytes: suite },
  ])
  try {
    const remaining = Math.floor(until - performance.now())
    ensure(remaining > 0)
    const result = await runNode(stage, ['--test', workFiles[1]], signal, remaining, false, true)
    signal.throwIfAborted()
    ensure(result.started && performance.now() <= until)
    const pass = /^# pass [1-9]\d*$/m.test(result.stdout)
    const fail = /^# fail [1-9]\d*$/m.test(result.stdout)
    if (result.status === 0 && pass && !fail) {
      if (expectedCount !== undefined) {
        const lines = result.stdout.split('\n')
        for (const key of ['tests', 'pass', 'fail', 'cancelled', 'skipped', 'todo']) {
          const matches = lines.filter((line) => line.startsWith('# ' + key + ' '))
          const count = key === 'tests' || key === 'pass' ? expectedCount : 0
          ensure(matches.length === 1 && matches[0] === '# ' + key + ' ' + count)
        }
      }
      return 0
    }
    if (result.status === 1 && fail && result.stdout.includes('ERR_ASSERTION')) return 1
    throw new Error('Inconclusive QA')
  } finally {
    dispose()
  }
}
export async function performWork(job: Job): Promise<WorkOutcome> {
  const { run, a, git, signal, guard } = job
  const id = a.id
  const external = run.workflow?.mode === 't3' && a.task !== 'qa'
  const result = external ? await live(job) : undefined
  const path = result?.path ?? (await git.checkout(a))
  guard()
  if (a.task === 'qa' || a.task === 'review') {
    const [module, suite] = await git.inspect(path, a, a.input)
    if (!module || !suite) throw new Error('Missing candidate')
    const slot = { root: dirname(dirname(git.root)), id: a.id }
    const start = performance.now(),
      until = start + run.seconds * 1000
    if (a.task === 'qa') {
      let stage: InconclusiveQA['stage'] = 'qa_acceptance'
      let verdict: WorkOutcome['verdict'] = 'passed'
      let durationMs: number
      try {
        const verify = (source: string) => check(run, module, source, signal, until, slot)
        if (await verify(tests(run, examples))) verdict = 'logic'
        else {
          stage = 'qa_generated'
          if (await verify(suite)) {
            // Prove the expected value contradicts the selected operation AND
            // that this module satisfies independent checks on every test input.
            const { spec } = expressions(run)
            const inputs = disputedInputs(spec, suite)
            // A new runner must see the exact call sequence, including repeats.
            // Prepending the intake example changes the state of some modules.
            if (
              !inputs ||
              (await check(
                run,
                module,
                tests(run, inputs, 'replay'),
                signal,
                until,
                slot,
                inputs.length,
              ))
            )
              throw new InconclusiveQA(stage)
            verdict = 'test_fault'
          }
        }
        durationMs = Math.ceil(performance.now() - start)
        ensure(durationMs <= run.seconds * 1000)
      } catch {
        signal.throwIfAborted()
        throw new InconclusiveQA(stage)
      }
      await git.inspect(path, a, a.input)
      return {
        id,
        commit: a.input,
        verdict,
        exit: verdict === 'passed' ? 0 : 1,
        durationMs,
        checks:
          verdict === 'logic'
            ? { independent: 1, generated: null }
            : verdict === 'test_fault'
              ? { independent: 0, generated: 1, disputed: 0 }
              : { independent: 0, generated: 0 },
      }
    }
    if (result) {
      const vote = parseMinutesVerdict(result.output, a.input)
      return vote.pass
        ? { id, commit: a.input, turn: result.turn, verdict: 'approved' }
        : {
            id,
            commit: a.input,
            turn: result.turn,
            verdict: 'rejected',
            reason: vote.reason ?? 'OTHER',
          }
    }
    // An independent read-only reviewer requires the regression to fail on the original code.
    if (!git.original) throw new Error('Review only')
    const [original] = await git.original()
    if (!original) throw new Error('Missing base')
    const red = await check(run, original, suite, signal, until, slot)
    return red
      ? { id, commit: a.input, verdict: 'approved' }
      : { id, commit: a.input, verdict: 'rejected', reason: 'TESTS' }
  }
  if (result) ensure(result.output === 'DONE')
  else {
    const name = outputFile(a.task, namesFor(run))
    if (!name) throw new Error('No write grant')
    writeFileSync(join(path, name), sample(run, a))
  }
  guard()
  if (!git.record) throw new Error('Read-only task')
  const commit = await git.record(path, a)
  return { id, commit, verdict: 'written', ...(result && { turn: result.turn }) }
}
