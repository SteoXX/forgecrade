import { randomUUID } from 'node:crypto'
import {
  approvalLifetimeMs,
  taskScope,
  type TaskView,
  type TaskBinding,
} from '@forgecrade/contracts'
import { checkDecision, Conflict, type Transition } from '@forgecrade/domain'
import type { TaskRuntime, ToyRepository, Snapshot } from '@forgecrade/runtime'
import { digest, type Journal } from '@forgecrade/store'

type Repository = Pick<ToyRepository, 'provision' | 'assertReady' | 'test' | 'diff'>
export class TaskService {
  constructor(
    private readonly journal: Journal,
    private readonly git: Repository,
    private readonly runtime: TaskRuntime,
  ) {}
  read() {
    const view = this.journal.read()
    this.#registration(view)
    return view
  }
  #registration({ events }: TaskView) {
    const first = events[0]
    if (!first) return
    if (first.status !== 'registered' || first.runtime !== this.runtime.kind)
      throw new Conflict('Wrong runtime')
    return first
  }
  #inspect(sha: string): Snapshot {
    try {
      return this.runtime.inspect(sha)
    } catch {
      return { status: 'unknown' }
    }
  }
  #evidence(sha: string, binding: TaskBinding) {
    const current = this.#inspect(sha)
    if (
      current.status !== 'completed' ||
      JSON.stringify(current.binding) !== JSON.stringify(binding)
    )
      throw new Conflict('Unconfirmed runtime')
    return this.git.diff(sha, binding.worktree)
  }
  #valid(view: TaskView) {
    const test = view.events.find((e) => e.status === 'testing')
    const last = view.events.at(-1)
    if (!test || last?.status !== 'awaiting_approval') return false
    try {
      return this.#evidence(last.gate.baseSha, test.binding) === last.diff
    } catch {
      return false
    }
  }
  command(raw: unknown) {
    return this.journal.command(raw, (view, input, clock) => {
      const first = this.#registration(view)
      const last = view.events.at(-1)
      switch (input.op) {
        case 'register': {
          if (first) throw new Conflict('Already registered')
          const baseSha = this.git.provision()
          this.git.assertReady(baseSha)
          return { status: 'registered', baseSha, runtime: this.runtime.kind }
        }
        case 'start':
          if (!first || last?.status !== 'registered' || input.baseSha !== first.baseSha)
            throw new Conflict('Wrong start context')
          this.git.assertReady(first.baseSha)
          return { status: 'queued' }
        case 'decide':
          checkDecision(last, input, clock())
          if (!this.#valid(view)) return { status: 'invalidated' }
          return checkDecision(last, input, clock())
      }
    })
  }
  // The committed dispatch is a permanent claim. There is no lease expiry or takeover.
  dispatch() {
    const view = this.read()
    const first = this.#registration(view)
    if (!first || view.events.at(-1)?.status !== 'queued') return
    const claimed = this.journal.advance(view.events.length, () => ({ status: 'dispatched' }))
    if (!claimed) return
    try {
      this.git.assertReady(first.baseSha)
      this.runtime.submit(first.baseSha)
    } catch {
      // The response can disappear on either side of the process boundary.
    }
  }
  recover() {
    this.dispatch()
    let view = this.read()
    const first = this.#registration(view)
    if (!first) return view
    const sha = first.baseSha
    const last = view.events.at(-1)
    if (last?.status === 'awaiting_approval') {
      if (!this.#valid(view))
        this.journal.advance(view.events.length, () => ({ status: 'invalidated' }))
      return this.read()
    }
    // A competing observer may have paused on an earlier, missing receipt.
    // Retry the observation once against the new sequence, never the dispatch.
    for (let attempt = 0; attempt < 2; attempt++) {
      const state = view.events.at(-1)?.status
      if (state !== 'dispatched' && state !== 'paused') {
        if (attempt > 0) return view
        break
      }
      const snapshot = this.#inspect(sha)
      if (snapshot.status === 'unknown' && state === 'paused') return this.read()
      const updated = this.journal.advance(view.events.length, (): Transition => {
        switch (snapshot.status) {
          case 'unknown':
            return { status: 'paused' }
          case 'failed':
            return { status: 'failed', reason: 'runtime' }
          case 'completed':
            return { status: 'testing', binding: snapshot.binding }
        }
      })
      if (updated) {
        view = updated
        break
      }
      view = this.read()
      if (attempt === 1) return view
    }
    const testing = view.events.at(-1)
    if (testing?.status === 'testing') {
      // This step has no side effects and can be repeated after interruption.
      let diff: string
      try {
        this.git.test(sha, testing.binding.worktree)
      } catch {
        this.journal.advance(view.events.length, () => ({ status: 'failed', reason: 'tests' }))
        return this.read()
      }
      try {
        diff = this.#evidence(sha, testing.binding)
      } catch {
        this.journal.advance(view.events.length, () => ({ status: 'failed', reason: 'isolation' }))
        return this.read()
      }
      this.journal.advance(view.events.length, (at) => ({
        status: 'awaiting_approval',
        diff,
        gate: {
          ...taskScope,
          id: randomUUID(),
          baseSha: sha,
          diffHash: digest(diff),
          actor: 'local-reviewer',
          action: 'record-result',
          destination: 'local-audit',
          risk: 'low',
          expiresAt: at + approvalLifetimeMs,
        },
      }))
    }
    return this.read()
  }
}
