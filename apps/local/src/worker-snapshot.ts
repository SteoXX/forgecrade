import { copyFileSync, fstatSync, lstatSync, mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, sep } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { isDeepStrictEqual } from 'node:util'
import { directory, ensure } from '@forgecrade/runtime'
import { ProjectJournal } from '@forgecrade/store'

// The worker observer holds an exclusive directory lock. CLI projections hold
// a shared lock and must also pass the stability checks. Even readOnly SQLite
// can create WAL sidecars, so never open the original database here.
function boundary(state: string, fd: number) {
  const locked = fstatSync(fd, { bigint: true })
  const current = lstatSync(directory(state), { bigint: true })
  ensure(current.dev === locked.dev && current.ino === locked.ino)
  const file = join(state, 'state.sqlite')
  const stamp = (suffix: string) => {
    const info = lstatSync(file + suffix, { bigint: true, throwIfNoEntry: false })
    if (!info) return undefined
    ensure(info.isFile() && info.nlink === 1n)
    return {
      dev: info.dev,
      ino: info.ino,
      size: info.size,
      modified: info.mtimeNs,
      changed: info.ctimeNs,
    }
  }
  const main = stamp('')
  ensure(!!main && main.size > 0n && !stamp('-journal'))
  return { directory: current.ctimeNs, main, wal: stamp('-wal'), shm: stamp('-shm') }
}

export class UnstableSnapshot extends Error {}

export function observerSnapshot(state: string, fd: number) {
  const before = boundary(state, fd)
  const verify = () => {
    try {
      ensure(isDeepStrictEqual(before, boundary(state, fd)))
    } catch {
      throw new UnstableSnapshot()
    }
  }
  const parent = realpathSync(tmpdir())
  ensure(parent !== state && !parent.startsWith(state + sep))
  const temp = mkdtempSync(join(parent, 'forgecrade-observe-'))
  const from = join(state, 'state.sqlite'),
    file = join(temp, 'copy.sqlite')
  try {
    copyFileSync(from, file)
    const bytes = before.wal?.size ?? 0n
    if (bytes) copyFileSync(from + '-wal', file + '-wal')
    verify()
    // Rebuild SHM only in scratch. Refuse an unreadable or partial WAL
    // rather than quietly projecting an older main database.
    const db = new DatabaseSync(file)
    try {
      db.exec('PRAGMA temp_store=MEMORY')
      ensure(db.prepare('PRAGMA quick_check(1)').get()?.quick_check === 'ok')
      if (bytes) {
        const size = db.prepare('PRAGMA page_size').get()?.page_size
        const row = db.prepare('PRAGMA wal_checkpoint(PASSIVE)').get()
        ensure(
          typeof size === 'number' &&
            row?.busy === 0 &&
            typeof row.log === 'number' &&
            row.log > 0 &&
            row.log === row.checkpointed &&
            32n + BigInt(row.log) * BigInt(size + 24) === bytes,
        )
      }
      db.exec('PRAGMA query_only=ON')
      const journal = new ProjectJournal(db, Date.now, file)
      return {
        journal,
        verify,
        close() {
          try {
            verify()
          } finally {
            try {
              db.close()
            } finally {
              rmSync(temp, { recursive: true, force: true })
            }
          }
        },
      }
    } catch (error) {
      db.close()
      throw error
    }
  } catch (error) {
    rmSync(temp, { recursive: true, force: true })
    throw error
  }
}
