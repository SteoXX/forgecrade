import { DatabaseSync } from 'node:sqlite'
import {
  PreviewConfirmationV1,
  PreviewIntentV1,
  PreviewKey,
  PreviewOutcomeV1,
  PreviewResponseV1,
} from '@forgecrade/contracts'
import { PreviewError, previewDigest, previewJson, previewPlan } from '@forgecrade/domain'
import { transaction } from './migrations.js'

const applicationId = 0x46435056

export class PreviewJournal {
  readonly #db: DatabaseSync

  constructor(path: string, mode: 'create' | 'read' | 'confirm') {
    this.#db = new DatabaseSync(path, { readOnly: mode === 'read' })
    try {
      this.#db.exec('PRAGMA busy_timeout=3000')
      if (mode === 'create') {
        transaction(this.#db, 'IMMEDIATE', () => {
          if (
            this.#db.prepare('PRAGMA application_id').get()?.application_id === 0 &&
            this.#db.prepare('PRAGMA user_version').get()?.user_version === 0 &&
            !this.#db.prepare('SELECT 1 FROM sqlite_schema LIMIT 1').get()
          ) {
            this.#db.exec(`
              PRAGMA application_id=${applicationId};
              PRAGMA user_version=1;
              CREATE TABLE preview_events (
                run TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
                sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 3),
                body TEXT NOT NULL CHECK(json_valid(body)),
                hash TEXT NOT NULL CHECK(length(hash)=64),
                PRIMARY KEY(run,revision,sequence)
              ) STRICT;
              CREATE TRIGGER preview_immutable_update BEFORE UPDATE ON preview_events
                BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END;
              CREATE TRIGGER preview_immutable_delete BEFORE DELETE ON preview_events
                BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END;
            `)
          }
        })
      }
      if (
        this.#db.prepare('PRAGMA application_id').get()?.application_id !== applicationId ||
        this.#db.prepare('PRAGMA user_version').get()?.user_version !== 1
      )
        throw new PreviewError('incompatible_replay')
      if (mode !== 'read') this.#db.exec('PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL')
    } catch (error) {
      this.#db.close()
      throw error
    }
  }

  close() {
    this.#db.close()
  }

  #lastRevision({ runId }: PreviewKey) {
    return this.#db
      .prepare('SELECT max(revision) AS latest FROM preview_events WHERE run=?')
      .get(runId)?.latest
  }

  #append({ runId, revision }: PreviewKey, sequence: number, event: unknown) {
    const body = previewJson(event)
    this.#db
      .prepare('INSERT INTO preview_events VALUES(?,?,?,?,?)')
      .run(runId, revision, sequence, body, previewDigest(body))
  }

  #read(key: PreviewKey) {
    const rows = this.#db
      .prepare(
        'SELECT sequence,body,hash FROM preview_events WHERE run=? AND revision=? ORDER BY sequence',
      )
      .all(key.runId, key.revision)
    if (!rows.length) return null
    try {
      const [first, second, third] = rows.map(({ sequence, body, hash }, index): unknown => {
        if (sequence !== index + 1 || typeof body !== 'string' || previewDigest(body) !== hash)
          throw new Error('Invalid event')
        const event: unknown = JSON.parse(body)
        if (previewJson(event) !== body) throw new Error('Invalid event encoding')
        return event
      })
      const intent = PreviewIntentV1.parse(first)
      const { context, contextDigest, manifest } = intent
      if (
        context.runId !== key.runId ||
        context.revision !== key.revision ||
        contextDigest !== previewDigest(previewJson(context)) ||
        context.policyDigest !== previewDigest(previewJson(manifest)) ||
        context.case.caseId !== manifest.caseId ||
        context.case.environmentDigest !== manifest.environmentDigest ||
        previewJson(context.limits) !== previewJson(manifest.limits) ||
        previewJson(context.files.map(({ path, writable }) => ({ path, writable }))) !==
          previewJson(manifest.files) ||
        previewJson(context.checks) !==
          previewJson(manifest.checks.map(({ id, timeoutMs }) => ({ id, timeoutMs })))
      )
        throw new Error('Invalid intent')
      const outcome = rows.length > 1 ? PreviewOutcomeV1.parse(second) : null
      if (
        outcome?.kind === 'proposal' &&
        previewJson(previewPlan(outcome.plan, context)) !== previewJson(outcome)
      )
        throw new Error('Invalid proposal')
      const confirmation = rows.length > 2 ? PreviewConfirmationV1.parse(third) : null
      if (
        confirmation &&
        (outcome?.kind !== 'proposal' || confirmation.planDigest !== outcome.planDigest)
      )
        throw new Error('Invalid confirmation')
      return { intent, outcome, confirmation }
    } catch {
      throw new PreviewError('incompatible_replay')
    }
  }

  lookup(key: PreviewKey) {
    return this.#read(PreviewKey.parse(key))
  }

  reserve(raw: PreviewIntentV1) {
    const intent = PreviewIntentV1.parse(raw)
    const key = { runId: intent.context.runId, revision: intent.context.revision }
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (prior) {
        if (previewJson(prior.intent) !== previewJson(intent))
          throw new PreviewError('revision_conflict')
        return false
      }
      const latest = this.#lastRevision(key)
      if (key.revision !== (typeof latest === 'number' ? latest + 1 : 1))
        throw new PreviewError('revision_conflict')
      if (typeof latest === 'number') {
        const previous = this.#read({ runId: key.runId, revision: latest })?.intent
        if (
          !previous ||
          previous.rootScope !== intent.rootScope ||
          previous.repositoryIdentity !== intent.repositoryIdentity ||
          previous.project !== intent.project ||
          previous.branch !== intent.branch ||
          previous.context.case.caseId !== intent.context.case.caseId
        )
          throw new PreviewError('revision_conflict')
      }
      this.#append(key, 1, intent)
      this.#read(key)
      return true
    })
  }

  finish(key: PreviewKey, outcome: PreviewOutcomeV1) {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (!prior || prior.outcome) throw new PreviewError('revision_conflict')
      this.#append(key, 2, PreviewOutcomeV1.parse(outcome))
      return this.response(key)
    })
  }

  response(key: PreviewKey): PreviewResponseV1 {
    const record = this.lookup(key)
    if (!record) throw new PreviewError('unknown_preview')
    const receipt = {
      version: 1,
      runId: key.runId,
      revision: key.revision,
      contextDigest: record.intent.contextDigest,
      sequence: record.outcome ? 2 : 1,
    }
    const outcome = record.outcome ?? { kind: 'refusal', reason: 'planning_pending' }
    return PreviewResponseV1.parse({
      ...outcome,
      ...(outcome.kind === 'question' ? { status: 'needs_input' } : {}),
      receipt,
    })
  }

  confirm(key: PreviewKey, planDigest: string) {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (!prior) throw new PreviewError('unknown_preview')
      if (this.#lastRevision(key) !== key.revision || prior.outcome?.kind !== 'proposal')
        throw new PreviewError('revision_conflict')
      if (prior.outcome.planDigest !== planDigest) throw new PreviewError('digest_mismatch')
      if (!prior.confirmation) this.#append(key, 3, { version: 1, planDigest, at: Date.now() })
      return PreviewResponseV1.parse({
        kind: 'result',
        status: 'preview_confirmed',
        planDigest,
        receipt: {
          version: 1,
          runId: key.runId,
          revision: key.revision,
          sequence: 3,
          contextDigest: prior.intent.contextDigest,
        },
      })
    })
  }
}
