import { createHash, randomUUID } from 'node:crypto'
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  writeFileSync,
  fsyncSync,
  openSync,
} from 'node:fs'
import { join, basename } from 'node:path'
import { z } from 'zod'
import { RestoreReport, SnapshotRequest } from '@forgecrade/contracts'
import { inventory, Store } from '@forgecrade/store'
import { acquireDirectory, directory, ensure, withFixtureLock } from '@forgecrade/runtime'
import { histories, readMinutes, readBytes, records, json } from './archive-inventory.js'
import { archiveGit, restoreGit } from './archive-git.js'

const max = 32 * 1024 * 1024
const hash = SnapshotRequest.shape.digest
const manifest = z.strictObject({
  version: z.literal(1),
  id: z.uuid(),
  at: z.int().positive(),
  fingerprint: hash,
  files: z
    .array(z.strictObject({ bytes: z.int().positive().max(max), sha256: hash }))
    .min(2)
    .max(66),
})
const encode = (value: unknown) => Buffer.from(JSON.stringify(value))
const digest = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex')
const name = (i: number) =>
  i === 0 ? 'state.sqlite' : i === 1 ? 'records.json' : 'objects-' + (i - 2) + '.pack'
function write(path: string, data: Buffer) {
  writeFileSync(path, data, { flag: 'wx', mode: 0o600, flush: true })
}
function sync(path: string) {
  const fd = openSync(directory(path), 'r')
  try {
    fsyncSync(fd)
  } finally {
    closeSync(fd)
  }
}
function privateDir(root: string, name: string) {
  const path = join(directory(root), name)
  if (!existsSync(path)) mkdirSync(path, { mode: 0o700 })
  return directory(path)
}
function materialize(
  path: string,
  meta: z.infer<typeof manifest>,
  files: Buffer[],
  scope?: string,
) {
  const [db, proof, ...packs] = files
  if (!db || !proof) throw new Error('Missing snapshot data')
  const file = join(path, 'state.sqlite')
  write(file, db)
  write(join(path, 'records.json'), proof)
  const state = inventory(file)
  ensure(meta.fingerprint === state.summary.fingerprint)
  if (scope) ensure(state.projects.every((project) => project.root === scope))
  const data = records.parse(json(join(path, 'records.json'), max))
  const { list, unresolved } = histories(state, data)
  ensure(list.length === packs.length)
  for (const [i, h] of list.entries()) {
    const pack = packs[i]
    if (!pack) throw new Error('Missing Git evidence')
    restoreGit(path, h, pack)
  }
  return {
    projects: state.projects.length,
    repositories: list.length,
    receipts: data.receipts.length,
    unresolved,
  }
}
// Run offline. All CLI writers hold the matching shared lock for their lifetime.
export function snapshot(root: string) {
  const fd = acquireDirectory(root)
  try {
    const path = join(root, 'state.sqlite')
    readBytes(path, max)
    // Drain sidecars through the normal owner first. Never omit an outcome
    // that hasn't yet made it into the replayable journal.
    ensure(!readdirSync(root).some((n) => /^state\.sqlite\.(check|suggest)-/.test(n)))
    const store = new Store(path)
    try {
      const copy = store.backup()
      try {
        const state = inventory(copy.file)
        ensure(state.summary.fingerprint === copy.restore().fingerprint)
        const data = { minutes: readMinutes(root), receipts: [], held: [] }
        const { list } = histories(state, data, root)
        const files = [readBytes(copy.file, max), encode(records.parse(data))]
        let size = files.reduce((total, file) => total + file.length, 0)
        for (const h of list) {
          const pack = archiveGit(root, h)
          size += pack.length
          ensure(size <= max)
          files.push(pack)
        }
        ensure(size <= max)
        const meta = manifest.parse({
          version: 1,
          id: randomUUID(),
          at: Date.now(),
          fingerprint: state.summary.fingerprint,
          files: files.map((b) => ({ bytes: b.length, sha256: digest(b) })),
        })
        // Never announce an untested archive. The temporary backup owns this scratch space.
        materialize(mkdtempSync(join(copy.file, '..', 'verify-')), meta, files)
        const bytes = encode(meta),
          id = digest(bytes)
        const parent = privateDir(root, 'snapshots')
        const area = join(parent, id)
        mkdirSync(area, { mode: 0o700 })
        for (const [i, data] of files.entries()) write(join(area, name(i)), data)
        write(join(area, 'manifest.json'), bytes)
        sync(area)
        sync(parent)
        return { version: 1, digest: id, repositories: list.length }
      } finally {
        copy.dispose()
      }
    } finally {
      store.close()
    }
  } finally {
    closeSync(fd)
  }
}

export function restore(root: string, id: string, scope?: string) {
  const area = directory(join(directory(root), 'snapshots', hash.parse(id)))
  const bytes = readBytes(join(area, 'manifest.json'))
  ensure(digest(bytes) === id)
  const meta = manifest.parse(JSON.parse(bytes.toString()))
  ensure(meta.files.reduce((sum, f) => sum + f.bytes, 0) <= max)
  const files = meta.files.map((file, i) => {
    const data = readBytes(join(area, name(i)), file.bytes)
    ensure(data.length === file.bytes && digest(data) === file.sha256)
    return data
  })
  const parent = privateDir(root, 'restored')
  return withFixtureLock(parent, () => {
    ensure(readdirSync(parent).length < 12)
    const target = mkdtempSync(join(parent, 'restore-'))
    try {
      const counts = materialize(target, meta, files, scope)
      const result = RestoreReport.parse({
        version: 1,
        digest: id,
        folder: basename(target),
        ...counts,
      })
      write(join(target, 'manifest.json'), bytes)
      write(join(target, 'HISTORY.json'), encode(result))
      sync(target)
      sync(parent)
      return result
    } catch (error) {
      // The only removable tree is the directory created by this invocation.
      rmSync(target, { force: true, recursive: true })
      throw error
    }
  })
}
