// Generated only inside a fresh benchmark. Neither arm sees a user's project.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { workFiles, workSeed } from '@forgecrade/contracts'
import { env, gitOptions, regular, turnReceipt, turnIntent } from '@forgecrade/runtime'

export const branches = 1024
export const perBranch = 32
export const goal = {
  request: 'Uniforma le etichette del catalogo per API e UI.',
  criterion:
    'Togli solo gli spazi esterni e converti in maiuscolo, mantenendo gli spazi interni. Aggiungi test di regressione.',
  input: '  Città  Blu  ',
  expected: 'CITTÀ  BLU',
}
const fixed = '2001-01-01T00:00:00Z'
export function git(repo: string, ...args: string[]) {
  return execFileSync(
    '/usr/bin/git',
    [...gitOptions, '-c', 'user.name=Catalog', '-c', 'user.email=catalog@example.invalid', ...args],
    {
      cwd: repo,
      encoding: 'utf8',
      timeout: 15000,
      maxBuffer: 524288,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: {
        ...env,
        GIT_AUTHOR_DATE: fixed,
        GIT_COMMITTER_DATE: fixed,
        GIT_NO_REPLACE_OBJECTS: '1',
        GIT_NO_LAZY_FETCH: '1',
      },
    },
  ).trimEnd()
}
export function blob(repo: string, id: string) {
  const data = execFileSync('/usr/bin/git', [...gitOptions, 'cat-file', 'blob', id], {
    cwd: repo,
    env,
    timeout: 5000,
    maxBuffer: 8192,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  assert.ok(data.length && !data.includes(0) && data.equals(Buffer.from(data.toString())))
  assert.equal(
    createHash('sha1')
      .update('blob ' + data.length + '\0')
      .update(data)
      .digest('hex'),
    id,
  )
  return data
}
const contract = [
  "import { format } from '../index.mjs'",
  'export function label(value) { return format(value) }',
  'export function book({id,title,copies}) {return {id, label:label(title), available:copies>0}}',
].join('\n')
const api = [
  "import {readFileSync} from 'node:fs'",
  "import {book} from './contract.mjs'",
  'export function get(request){',
  ' const id = /^\\/branches\\/(0|[1-9]\\d{0,3})$/.exec(new URL(request.url).pathname)?.[1]',
  ' if(id===undefined || Number(id)>=' + branches + ') return new Response(null,{status:404})',
  " const shelf=JSON.parse(readFileSync(new URL('./'+id+'.json',import.meta.url)))",
  ' return Response.json(shelf.map(book))',
  '}',
].join('\n')
const ui = [
  "import {label} from './contract.mjs'",
  'export function render(rows,search){',
  ' const visible=rows.filter(row=>row.label.includes(label(search)))',
  " return visible.map(row=>'<li data-id=\"'+row.id+'\">'+row.label.replaceAll('&','&amp;').replaceAll('<','&lt;')+(row.available?' · disponibile':' · in prestito')+'</li>').join('')",
  '}',
].join('\n')
const titles = [
  '  Città  Blu  ',
  'Luna & Sole',
  'Nord-Est',
  '  Vol. 12',
  'Via <Roma> ',
  'Nuvola bianca',
  '  tè verde ',
  'Stella',
]
const catalog = new Map([
  ['contract.mjs', contract],
  ['api.mjs', api],
  ['ui.mjs', ui],
])
for (let i = 0; i < branches; i++) {
  const rows = Array.from({ length: perBranch }, (_, n) => ({
    id: i * perBranch + n,
    title: ' ' + titles[n % titles.length] + ' ' + (n + 1) + '  ',
    copies: (i + n) % 5,
  }))
  catalog.set(i + '.json', JSON.stringify(rows))
}
export function generate(repo: string) {
  const dir = join(repo, 'library')
  mkdirSync(dir)
  for (const [name, value] of catalog) writeFileSync(join(dir, name), value, { flag: 'wx' })
}
export function verifyCatalog(repo: string) {
  const dir = join(repo, 'library')
  assert.equal(readdirSync(dir).length, catalog.size)
  for (const [name, value] of catalog) regular(join(dir, name), value)
}

export function confirmTurns(root: string, count: number) {
  const receipts = join(root, 't3-receipts')
  const names = readdirSync(receipts)
  const keys = names.filter((name) => name.endsWith('.intent')).map((name) => name.slice(0, -7))
  assert.equal(keys.length, count)
  assert.equal(names.filter((name) => name.endsWith('.receipt')).length, count)
  const runs = new Set<string>()
  const threads = new Set<string>()
  for (const key of keys) {
    const intent = turnIntent.parse(
      JSON.parse(readFileSync(join(receipts, key + '.intent'), 'utf8')),
    )
    const { turn } = turnReceipt.parse(
      JSON.parse(readFileSync(join(receipts, key + '.receipt'), 'utf8')),
    )
    assert.equal(intent.key, key)
    assert.equal(intent.sha, turn.inputSha)
    const intervals = join(root, key.slice(0, 36), 'intervals')
    assert.deepEqual(readdirSync(intervals).sort(), [
      turn.worktree + '.json',
      turn.worktree + '.started',
    ])
    assert.deepEqual(JSON.parse(readFileSync(join(intervals, turn.worktree + '.json'), 'utf8')), {
      startedAt: turn.startedAt,
      completedAt: turn.completedAt,
    })
    threads.add(turn.threadId)
    runs.add(turn.runId)
  }
  assert.equal(threads.size, count)
  assert.equal(runs.size, count)
}

export function seed(repo: string) {
  mkdirSync(repo, { mode: 0o700 })
  const run = (...args: string[]) => git(repo, ...args)
  run('init', '-q', '--template=', '--object-format=sha1', '-b', 'main')
  for (const [i, name] of workFiles.entries())
    writeFileSync(join(repo, name), workSeed[i] ?? '', { flag: 'wx' })
  generate(repo)
  run('add', '--', ...workFiles, 'library')
  run('commit', '-qm', 'Library baseline')
  const base = run('rev-parse', 'HEAD')
  const tree = run('rev-parse', 'HEAD:library')
  assert.equal(run('remote'), '')
  writeFileSync(join(repo, 'index.mjs'), '// local draft\n')
  writeFileSync(join(repo, 'notes.txt'), 'local notes', { flag: 'wx' })
  const snapshot = (extra?: string) => {
    verifyCatalog(repo)
    const hash = createHash('sha256')
    for (const file of ['.git/index', ...workFiles, 'notes.txt'])
      hash.update(readFileSync(join(repo, file)))
    return [
      run('symbolic-ref', 'HEAD'),
      run('show-ref', '--heads')
        .split('\n')
        .filter((row) => !extra || row !== base + ' refs/heads/' + extra),
      run('remote'),
      run('status', '--porcelain', '--ignored'),
      hash.digest('hex'),
    ]
  }
  const initial = snapshot()
  function intact(extra?: string) {
    assert.deepEqual(snapshot(extra), initial)
    assert.equal(run('rev-parse', 'main'), base)
    assert.equal(run('rev-list', '--count', 'main'), '1')
  }
  return { repo, base, tree, intact }
}
