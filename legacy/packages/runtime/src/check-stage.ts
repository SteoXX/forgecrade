import { createHash } from 'node:crypto'
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmdirSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { LocalId } from '@forgecrade/contracts'
import { directory, ensure } from './toy.js'
import { localOwner } from './fixture-lock.js'
import { durable } from './t3-plan.js'
import { z } from 'zod'

export type CheckSlot = { root: string; id: string }
function paths(slot: CheckSlot) {
  const parent = join(directory(slot.root), 'checks')
  const stage = join(parent, LocalId.parse(slot.id))
  return { parent, stage, marker: stage + '.json' }
}
function stamp(path: string) {
  const info = lstatSync(path, { bigint: true })
  return [info.dev, info.ino, info.ctimeNs].join('/')
}
function evidence(stage: string, files = readdirSync(directory(stage)).sort()) {
  ensure(
    files.length === 2 &&
      files.every((f) => ['index.mjs', 'index.test.mjs', 'label.mjs', 'build.mjs'].includes(f)),
  )
  const hash = createHash('sha256').update(stamp(stage))
  for (const name of files) {
    const path = join(stage, name)
    const info = lstatSync(path)
    ensure(info.isFile() && info.nlink === 1 && info.size <= 524288)
    hash.update(name).update(stamp(path)).update(readFileSync(path))
  }
  return hash.digest('hex')
}
const owner = z.strictObject({
  id: LocalId,
  pid: z.int().positive(),
  proof: z.string().regex(/^[0-9a-f]{64}$/),
})
// Only known journal slots, exact directory and files, and a departed owner.
// Never recurse through old temp directories, user repositories or worktrees.
export function retireCheck(slot: CheckSlot, created?: string) {
  try {
    const { parent, stage, marker } = paths(slot)
    if (!existsSync(marker)) return
    directory(parent)
    const info = lstatSync(marker)
    ensure(info.isFile() && info.nlink === 1 && info.size < 1024)
    const data = owner.parse(JSON.parse(readFileSync(marker, 'utf8')))
    const files = readdirSync(directory(stage)).sort()
    ensure(data.id === slot.id && data.proof === evidence(stage, files))
    if (created !== undefined) ensure(data.pid === process.pid && created === data.proof)
    else ensure(localOwner.exited(data.pid))
    for (const name of files) {
      ensure(['index.mjs', 'index.test.mjs', 'label.mjs', 'build.mjs'].includes(name))
      unlinkSync(join(stage, name))
    }
    rmdirSync(stage)
    unlinkSync(marker)
  } catch {
    // Ambiguous ownership or modified contents: retain for manual inspection.
  }
}
export function checkStage(slot: CheckSlot, inputs: { name: string; bytes: string | Buffer }[]) {
  const { parent, stage, marker } = paths(slot)
  if (!existsSync(parent)) mkdirSync(parent, { mode: 0o700 })
  directory(parent)
  ensure(!existsSync(marker))
  mkdirSync(stage, { mode: 0o700 })
  for (const { name, bytes } of inputs) {
    ensure(['index.mjs', 'index.test.mjs', 'label.mjs', 'build.mjs'].includes(name))
    writeFileSync(join(stage, name), bytes, { flag: 'wx', mode: 0o400 })
  }
  const proof = evidence(stage)
  durable(marker, { id: slot.id, pid: process.pid, proof })
  return { stage, dispose: () => retireCheck(slot, proof) }
}
