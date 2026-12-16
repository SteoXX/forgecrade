import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { workSeed } from '@forgecrade/contracts'
import { runNode } from '@forgecrade/runtime'
import { catalogBase, catalogTree, verifyCatalogGraph } from '../work-git.js'
import { generate, git, blob } from './catalog.js'

// The expected values are independent of the planner and generated suite.
const vectors = [
  ['  Città  Blu  ', 'CITTÀ  BLU'],
  ['', ''],
  [' \t ', ''],
  ['  Straße ', 'STRASSE'],
  ['a  b', 'A  B'],
  ['\tA\tb\n', 'A\tB'],
  [' gioia-12 ', 'GIOIA-12'],
  ['è già', 'È GIÀ'],
]
const build = [
  "import {get} from './library/api.mjs'",
  "import {render} from './library/ui.mjs'",
  "import {writeFileSync,readFileSync} from 'node:fs'",
  'for(let id=0;id<1024;id++){',
  " const rows=await get(new Request('http://catalog.invalid/branches/'+id)).json()",
  " const page='<ul>'+render(rows,'')+'</ul>'",
  " const output='/output/'+id+'.html'",
  " writeFileSync(output,page,{flag:'wx'})",
  " if(readFileSync(output,'utf8')!==page||page.split('<li ').length!==33)throw new Error('incomplete page')",
  '}',
].join('\n')
const suite = [
  "import assert from 'node:assert/strict'",
  "import test from 'node:test'",
  "import {get} from './library/api.mjs'",
  "import {render} from './library/ui.mjs'",
  "import {label} from './library/contract.mjs'",
  ...vectors.map(
    ([input, output], i) =>
      "test('label " +
      i +
      "',()=>assert.equal(label(" +
      JSON.stringify(input) +
      '),' +
      JSON.stringify(output) +
      '))',
  ),
  "const request=id=>new Request('http://catalog.invalid/branches/'+id)",
  "test('unknown branch',()=>assert.equal(get(request(1024)).status,404))",
  "test('complete catalog',async()=>{",
  "  const names=['CITTÀ  BLU','LUNA & SOLE','NORD-EST','VOL. 12','VIA <ROMA>','NUVOLA BIANCA','TÈ VERDE','STELLA']",
  '  for(let id=0;id<1024;id++){',
  '    const response=get(request(id));assert.equal(response.status,200)',
  "    assert.match(response.headers.get('content-type'),/^application\\/json/)",
  '    const rows=await response.json();assert.equal(rows.length,32)',
  "    for(let n=0;n<32;n++)assert.deepEqual(rows[n],{id:id*32+n,label:names[n%8]+(n%8===0?'   ':[4,6].includes(n%8)?'  ':' ')+(n+1),available:(id+n)%5!==0})",
  '  }',
  '})',
  "test('search and ordering',async()=>{",
  ' const rows=await get(request(0)).json()',
  " assert.equal(render(rows,'  cIttà  bLu  '),[0,8,16,24].map(n=>'<li data-id=\"'+n+'\">CITTÀ  BLU   '+(n+1)+(n===0?' · in prestito':' · disponibile')+'</li>').join(''))",
  " assert.equal(render(rows,'città blu'),'')",
  '})',
  "test('escaped labels',async()=>{",
  ' const rows=await get(request(1)).json()',
  " assert.ok(render(rows,' & ').includes('LUNA &amp; SOLE 2'))",
  " assert.ok(render(rows,'roma').includes('VIA &lt;ROMA>  5'))",
  '})',
].join('\n')
export const suiteId = createHash('sha256')
  .update(build + '\0' + suite)
  .digest('hex')

export async function scoreCatalog(repo: string, sha: string, signal: AbortSignal) {
  assert.match(sha, /^[a-f0-9]{40}$/)
  assert.equal(git(repo, 'rev-parse', sha + ':library'), catalogTree)
  assert.equal(git(repo, 'diff', '--name-only', catalogBase, sha), 'index.mjs\nindex.test.mjs')
  await verifyCatalogGraph(repo, sha)
  const stage = mkdtempSync(join(tmpdir(), 'forgecrade-catalog-'))
  try {
    generate(stage)
    const write = (name: string, text: string) => writeFileSync(join(stage, name), text)
    for (const name of ['index.mjs', 'index.test.mjs']) {
      const id = git(repo, 'rev-parse', sha + ':' + name)
      assert.equal(git(repo, 'ls-tree', sha, '--', name), '100644 blob ' + id + '\t' + name)
      const bytes = blob(repo, id)
      writeFileSync(join(stage, name), bytes)
    }
    const budget = AbortSignal.any([signal, AbortSignal.timeout(15000)])
    write('build.mjs', build)
    const built = await runNode(stage, ['build.mjs'], budget, 8000, true, true)
    assert.ok(built.started && built.status === 0)
    write('checks.mjs', suite)
    const run = async (name: string) => {
      const result = await runNode(stage, ['--test', name], budget, 8000, false, true)
      assert.ok(result.started)
      return result
    }
    const checks = await run('checks.mjs')
    const pass = Number(/^# pass (\d+)$/m.exec(checks.stdout)?.[1])
    const fail = Number(/^# fail (\d+)$/m.exec(checks.stdout)?.[1])
    assert.equal(pass + fail, 12)
    assert.equal(checks.status, fail ? 1 : 0)
    const green = await run('index.test.mjs')
    write('index.mjs', workSeed[0])
    const red = await run('index.test.mjs')
    return {
      build: true,
      pass,
      total: 12,
      suiteId,
      regression:
        green.status === 0 &&
        /^# pass [1-9]/m.test(green.stdout) &&
        red.status === 1 &&
        red.stdout.includes('ERR_ASSERTION'),
    }
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}
