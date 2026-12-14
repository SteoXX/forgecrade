import { DatabaseSync } from 'node:sqlite'
import {
  PreviewConfirmationV1,
  PreviewId,
  PreviewIntentV1,
  PreviewKey,
  PreviewOutcomeV1,
  PreviewReceiptV1,
  PreviewResponseV1,
  previewPhases,
} from '@forgecrade/contracts'
import {
  PreviewError,
  previewDigest,
  previewJson,
  previewPlan,
  previewPolicyDigest,
} from '@forgecrade/domain'
import { transaction } from './migrations.js'

const applicationId = 0x46435056
const schemaVersion = 2
const schema = [
  `CREATE TABLE preview_events (
    run TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
    sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 9007199254740991),
    phase TEXT NOT NULL CHECK(phase IN ('intent','outcome','confirmation')),
    body TEXT NOT NULL CHECK(json_valid(body)),
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(run,sequence), UNIQUE(run,revision,phase)
  ) STRICT`,
  `CREATE TRIGGER preview_immutable_update BEFORE UPDATE ON preview_events
    BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END`,
  `CREATE TRIGGER preview_immutable_delete BEFORE DELETE ON preview_events
    BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END`,
]

function replayError(error: unknown): never {
  if (
    error instanceof Error &&
    'errcode' in error &&
    typeof error.errcode === 'number' &&
    [1, 11, 17, 26].includes(error.errcode & 255)
  )
    throw new PreviewError('incompatible_replay')
  throw error
}

export class PreviewJournal {
  readonly #db: DatabaseSync

  constructor(
    path: string,
    mode: 'create' | 'read' | 'confirm',
    private readonly clock: () => number = Date.now,
  ) {
    let db: DatabaseSync | undefined
    try {
      this.#db = db = new DatabaseSync(path, { readOnly: mode === 'read' })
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
              PRAGMA user_version=${schemaVersion};
              ${schema.join(';\n')};
            `)
          }
        })
      }
      const objects = this.#db
        .prepare("SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'")
        .all()
      if (
        this.#db.prepare('PRAGMA application_id').get()?.application_id !== applicationId ||
        this.#db.prepare('PRAGMA user_version').get()?.user_version !== schemaVersion ||
        objects.length !== schema.length ||
        schema.some((sql) => !objects.some((object) => object.sql === sql))
      )
        throw new PreviewError('incompatible_replay')
      if (mode !== 'read') this.#db.exec('PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL')
    } catch (error) {
      db?.close()
      replayError(error)
    }
  }

  close() {
    this.#db.close()
  }

  #lastRevision(runId: string) {
    return this.#db
      .prepare('SELECT max(revision) AS latest FROM preview_events WHERE run=?')
      .get(runId)?.latest
  }

  #append({ runId, revision }: PreviewKey, phase: PreviewReceiptV1['phase'], event: unknown) {
    const body = previewJson(event)
    // All callers hold an IMMEDIATE transaction. Allocate from the run, including
    // events belonging to revisions whose peer may complete later.
    this.#db
      .prepare(
        `
        INSERT INTO preview_events (run,revision,sequence,phase,body,hash)
        SELECT ?,?,coalesce(max(sequence),0)+1,?,?,? FROM preview_events WHERE run=?
      `,
      )
      .run(runId, revision, phase, body, previewDigest(body), runId)
  }

  #read(key: PreviewKey) {
    const { runId, revision } = key
    try {
      const rows = this.#db
        .prepare(
          'SELECT sequence,phase,body,hash FROM preview_events WHERE run=? AND revision=? ORDER BY sequence',
        )
        .all(runId, revision)
      if (!rows.length) return null
      const [first, second, third] = rows.map(({ phase, body, hash }, index): unknown => {
        if (
          phase !== previewPhases[index] ||
          typeof body !== 'string' ||
          previewDigest(body) !== hash
        )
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
        context.policyDigest !== previewPolicyDigest(manifest, context.provenance) ||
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
      const receipts = rows.map(({ sequence, phase }) =>
        PreviewReceiptV1.parse({ version: 1, runId, revision, contextDigest, sequence, phase }),
      )
      return { intent, outcome, confirmation, receipts }
    } catch (error) {
      if (error instanceof Error && 'errcode' in error) replayError(error)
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
      const latest = this.#lastRevision(key.runId)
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
      this.#append(key, 'intent', intent)
      this.#read(key)
      return true
    })
  }

  finish(key: PreviewKey, outcome: PreviewOutcomeV1) {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (!prior || prior.outcome) throw new PreviewError('revision_conflict')
      this.#append(key, 'outcome', PreviewOutcomeV1.parse(outcome))
      return this.response(key)
    })
  }

  response(key: PreviewKey, includeConfirmation = false): PreviewResponseV1 {
    const record = this.lookup(key)
    if (!record) throw new PreviewError('unknown_preview')
    if (includeConfirmation && record.confirmation)
      return PreviewResponseV1.parse({
        kind: 'result',
        status: 'preview_confirmed',
        planDigest: record.confirmation.planDigest,
        confirmedAt: record.confirmation.at,
        receipt: record.receipts[2],
      })
    const outcome = record.outcome ?? { kind: 'refusal', reason: 'planning_pending' }
    return PreviewResponseV1.parse({
      ...outcome,
      ...(outcome.kind === 'question' ? { status: 'needs_input' } : {}),
      receipt: record.receipts[record.outcome ? 1 : 0],
    })
  }

  events(runId: string, after: number): PreviewResponseV1 {
    return transaction(this.#db, 'DEFERRED', () => {
      if (this.#lastRevision(PreviewId.parse(runId)) === null)
        throw new PreviewError('unknown_preview')
      const rows = this.#db
        .prepare(
          'SELECT revision,sequence FROM preview_events WHERE run=? AND sequence>? ORDER BY sequence LIMIT 100',
        )
        .all(runId, after)
      const byRevision = new Map<number, PreviewReceiptV1[]>()
      const receipts = rows.map(({ revision, sequence }, index) => {
        if (typeof revision !== 'number' || sequence !== after + index + 1)
          throw new PreviewError('incompatible_replay')
        let events = byRevision.get(revision)
        if (!events) {
          events = this.lookup({ runId, revision })?.receipts ?? []
          byRevision.set(revision, events)
        }
        const receipt = events.find((event) => event.sequence === sequence)
        if (!receipt) throw new PreviewError('incompatible_replay')
        return receipt
      })
      return PreviewResponseV1.parse({ kind: 'result', status: 'preview_events', receipts })
    })
  }

  confirm(key: PreviewKey, planDigest: string) {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (!prior) throw new PreviewError('unknown_preview')
      if (this.#lastRevision(key.runId) !== key.revision || prior.outcome?.kind !== 'proposal')
        throw new PreviewError('revision_conflict')
      if (prior.outcome.planDigest !== planDigest) throw new PreviewError('digest_mismatch')
      if (!prior.confirmation)
        this.#append(key, 'confirmation', { version: 1, planDigest, at: this.clock() })
      return this.response(key, true)
    })
  }
}
