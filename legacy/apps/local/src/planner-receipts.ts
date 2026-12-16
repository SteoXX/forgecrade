import { lstatSync, readFileSync, rmSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
import { SuggestionResult, type IntakeRun } from '@forgecrade/contracts'
import { Conflict, finishPlanning } from '@forgecrade/domain'
import { durable } from '@forgecrade/runtime'
import type { ProjectJournal } from '@forgecrade/store'

export function busy(error: unknown) {
  return (
    error instanceof Error &&
    'errcode' in error &&
    typeof error.errcode === 'number' &&
    (error.errcode & 255) === 5
  )
}

// One immutable result per reserved attempt. Neither recovery nor retries call a provider.
export class PlannerReceipts {
  private readonly pending = new Map<string, Promise<void>>()
  constructor(
    private journal: ProjectJournal,
    private scope: string,
    private lifetime: AbortSignal,
  ) {}
  saving(id: string) {
    return this.pending.has(id)
  }
  async wait() {
    await Promise.all(this.pending.values())
  }

  reconcile(project: string, run: IntakeRun, result?: SuggestionResult['result']) {
    const p = run.planning
    if (!p || this.pending.has(p.id)) return
    const path = this.journal.databasePath + '.suggest-' + p.id + '.json'
    const now = this.journal.now()
    const info = lstatSync(path, { throwIfNoEntry: false })
    let data: SuggestionResult
    if (info) {
      if (!info.isFile() || info.size > 16384) throw new Conflict('Invalid planner receipt')
      data = SuggestionResult.parse(JSON.parse(readFileSync(path, 'utf8')))
      if (
        data.project !== project ||
        data.run !== run.id ||
        data.id !== p.id ||
        data.token !== p.token ||
        data.context !== p.context
      )
        throw new Conflict('Planner receipt mismatch')
    } else {
      if (run.status !== 'planning' || (!result && now < p.expiresAt)) return
      data = SuggestionResult.parse({
        action: 'suggested',
        project,
        run: run.id,
        id: p.id,
        context: p.context,
        token: p.token,
        ...(p.version === 2 && { verifiedAt: now }),
        result: result && now < p.expiresAt ? result : { issue: 'unconfirmed' },
      })
      finishPlanning(structuredClone(run), data, now)
      durable(path, data)
    }
    const save = () => {
      try {
        this.journal.suggested(this.scope, data)
      } catch (error) {
        if (busy(error)) return false
        throw error
      }
      rmSync(path, { force: true })
      return true
    }
    if (save()) return
    const retry = async () => {
      for (let ms = 25; !this.lifetime.aborted; ms = Math.min(ms * 2, 500)) {
        await delay(ms)
        if (this.lifetime.aborted || save()) return
      }
    }
    // A permanent error leaves the file for explicit validation on next read / restart.
    this.pending.set(
      p.id,
      retry()
        .catch(() => {})
        .finally(() => this.pending.delete(p.id)),
    )
  }
}
