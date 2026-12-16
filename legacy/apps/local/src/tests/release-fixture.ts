import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { workFiles, workSeed } from '@forgecrade/contracts'
import { env, gitOptions, runNode } from '@forgecrade/runtime'

// Fixed, independent answers. The planner and its formatter are not the test oracle.
const inputs = ['  LuNa  BLU ', '', '   ', '  A\tB\nC ', 'città È', 'a--B 2', '  a b  ', 'LoGO']
export const cases = [
  {
    name: 'Bordi',
    task: 'trim',
    request: 'Togli solo gli spazi esterni.',
    outputs: ['LuNa  BLU', '', '', 'A\tB\nC', 'città È', 'a--B 2', 'a b', 'LoGO'],
  },
  {
    name: 'Minuscole',
    task: 'lower',
    request: 'Converti il testo in minuscolo.',
    outputs: ['  luna  blu ', '', '   ', '  a\tb\nc ', 'città è', 'a--b 2', '  a b  ', 'logo'],
  },
  {
    name: 'Maiuscole',
    task: 'upper',
    request: 'Converti il testo in maiuscolo.',
    outputs: ['  LUNA  BLU ', '', '   ', '  A\tB\nC ', 'CITTÀ È', 'A--B 2', '  A B  ', 'LOGO'],
  },
] as const
export type ReleaseCase = (typeof cases)[number]

export function criterion(example: ReleaseCase) {
  return JSON.stringify(inputs[0]) + ' → ' + JSON.stringify(example.outputs[0])
}

export function seedText(repo: string, pilot = false) {
  if (!pilot) mkdirSync(repo, { mode: 0o700 })
  const git = (...args: string[]) =>
    execFileSync('/usr/bin/git', [...gitOptions, ...args], {
      cwd: repo,
      encoding: 'utf8',
      timeout: 5000,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: {
        ...env,
        GIT_AUTHOR_DATE: '2001-01-01T00:00:00Z',
        GIT_COMMITTER_DATE: '2001-01-01T00:00:00Z',
      },
    })
  if (!pilot) {
    git('init', '--template=', '--object-format=sha1', '-q', '-b', 'main')
    for (const [i, name] of workFiles.entries())
      writeFileSync(join(repo, name), workSeed[i] ?? '', { flag: 'wx' })
    git('add', '--', ...workFiles)
    git(
      '-c',
      'user.name=Fixture',
      '-c',
      'user.email=fixture@example.invalid',
      'commit',
      '-qm',
      'Text baseline',
    )
  }
  const base = git('rev-parse', 'HEAD').trim()
  assert.equal(git('remote'), '')
  const snapshot = () =>
    createHash('sha256')
      .update(git('symbolic-ref', 'HEAD'))
      .update(git('show-ref', '--heads'))
      .update(git('remote'))
      .update(git('status', '--porcelain'))
      .update(readFileSync(join(repo, '.git/index')))
      .update(readFileSync(join(repo, workFiles[0])))
      .update(readFileSync(join(repo, workFiles[1])))
      .update(existsSync(join(repo, 'notes.txt')) ? readFileSync(join(repo, 'notes.txt')) : '')
      .digest('hex')
  return { base, git, snapshot }
}

export async function score(example: ReleaseCase, module: string) {
  assert.equal(example.outputs.length, inputs.length)
  assert.ok(Buffer.byteLength(module) > 0 && Buffer.byteLength(module) <= 8192)
  const suite = [
    "import test from 'node:test'",
    "import assert from 'node:assert/strict'",
    "import { format } from './index.mjs'",
    ...inputs.map(
      (input, i) =>
        "test('vector " +
        i +
        "',()=>assert.equal(format(" +
        JSON.stringify(input) +
        '),' +
        JSON.stringify(example.outputs[i]) +
        '))',
    ),
  ].join('\n')
  const stage = mkdtempSync(join(tmpdir(), 'forgecrade-vectors-'))
  try {
    writeFileSync(join(stage, workFiles[0]), module, { flag: 'wx' })
    writeFileSync(join(stage, workFiles[1]), suite, { flag: 'wx' })
    const result = await runNode(stage, ['--test', workFiles[1]], undefined, 5000, false, true)
    const pass = Number(/^# pass (\d+)$/m.exec(result.stdout)?.[1])
    const fail = Number(/^# fail (\d+)$/m.exec(result.stdout)?.[1])
    assert.ok(result.started && pass + fail === inputs.length && result.status === (fail ? 1 : 0))
    return { pass, total: inputs.length, suite: createHash('sha256').update(suite).digest('hex') }
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}
