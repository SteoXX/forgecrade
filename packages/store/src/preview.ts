import { DatabaseSync } from 'node:sqlite'
import {
  DeliveryEvent,
  ExecutionEvent,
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
  validateExecution,
  validateDelivery,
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
const executionSchema = [
  `CREATE TABLE execution_events (
    run TEXT NOT NULL, revision INTEGER NOT NULL,
    sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 512),
    body TEXT NOT NULL CHECK(json_valid(body)),
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(run,revision,sequence)
  ) STRICT`,
  `CREATE TRIGGER execution_immutable_update BEFORE UPDATE ON execution_events
    BEGIN SELECT RAISE(ABORT,'execution journal is append only'); END`,
  `CREATE TRIGGER execution_immutable_delete BEFORE DELETE ON execution_events
    BEGIN SELECT RAISE(ABORT,'execution journal is append only'); END`,
]

const deliverySchema = [
  `CREATE TABLE delivery_events (
    run TEXT NOT NULL, revision INTEGER NOT NULL,
    sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 64),
    body TEXT NOT NULL CHECK(json_valid(body)),
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(run,revision,sequence)
  ) STRICT`,
  `CREATE TRIGGER delivery_immutable_update BEFORE UPDATE ON delivery_events
    BEGIN SELECT RAISE(ABORT,'delivery journal is append only'); END`,
  `CREATE TRIGGER delivery_immutable_delete BEFORE DELETE ON delivery_events
    BEGIN SELECT RAISE(ABORT,'delivery journal is append only'); END`,
]

function journalError(error: unknown): never {
  if (error instanceof Error && 'errcode' in error && typeof error.errcode === 'number') {
    const code = error.errcode & 255
    if (code === 5) throw new PreviewError('journal_busy')
    if ([1, 11, 17, 26].includes(code)) throw new PreviewError('incompatible_replay')
  }
  throw error
}

export class PreviewJournal {
  readonly #db: DatabaseSync
  #execution = false

  constructor(
    path: string,
    mode: 'create' | 'read' | 'confirm' | 'execute' | 'deliver',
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
      const matches = (expected: string[]) =>
        objects.length === expected.length &&
        expected.every((sql) => objects.some((object) => object.sql === sql))
      this.#execution =
        matches([...schema, ...executionSchema]) ||
        matches([...schema, ...executionSchema, ...deliverySchema])
      if (
        this.#db.prepare('PRAGMA application_id').get()?.application_id !== applicationId ||
        this.#db.prepare('PRAGMA user_version').get()?.user_version !== schemaVersion ||
        (!this.#execution && !matches(schema))
      )
        throw new PreviewError('incompatible_replay')
      if (mode !== 'read') this.#db.exec('PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL')
      if ((mode === 'execute' || mode === 'deliver') && !this.#execution) {
        transaction(this.#db, 'IMMEDIATE', () => {
          const present = this.#db
            .prepare("SELECT sql FROM sqlite_schema WHERE name GLOB 'execution_*'")
            .all()
          if (!present.length) this.#db.exec(executionSchema.join(';\n'))
          else if (
            present.length !== executionSchema.length ||
            executionSchema.some((sql) => !present.some((object) => object.sql === sql))
          )
            throw new PreviewError('incompatible_replay')
        })
        this.#execution = true
      }
      if (mode === 'deliver') {
        transaction(this.#db, 'IMMEDIATE', () => {
          if (!this.#deliveryReady()) this.#db.exec(deliverySchema.join(';\n'))
        })
      }
    } catch (error) {
      db?.close()
      journalError(error)
    }
  }

  close() {
    this.#db.close()
  }

  #runTransaction<T>(
    runId: string,
    mode: 'IMMEDIATE' | 'DEFERRED',
    operation: (latest: number | null) => T,
  ): T {
    try {
      return transaction(this.#db, mode, () => {
        // The schema makes sequences positive and unique per run, so a contiguous
        // run has exactly as many events as its largest sequence.
        const progress = this.#db
          .prepare(
            `
            SELECT count(*) = coalesce(max(sequence),0) AS continuous, max(revision) AS latest
            FROM preview_events WHERE run=?
          `,
          )
          .get(runId)
        if (progress?.continuous !== 1) throw new PreviewError('incompatible_replay')
        const { latest } = progress
        if (latest !== null && typeof latest !== 'number')
          throw new PreviewError('incompatible_replay')
        return operation(latest)
      })
    } catch (error) {
      journalError(error)
    }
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
      if (error instanceof Error && 'errcode' in error) journalError(error)
      throw new PreviewError('incompatible_replay')
    }
  }

  lookup(raw: PreviewKey) {
    const key = PreviewKey.parse(raw)
    return this.#runTransaction(key.runId, 'DEFERRED', () => this.#read(key))
  }

  #history(key: PreviewKey) {
    if (!this.#executionReady()) return []
    try {
      const history = this.#db
        .prepare(
          'SELECT sequence,body,hash FROM execution_events WHERE run=? AND revision=? ORDER BY sequence',
        )
        .all(key.runId, key.revision)
        .map(({ sequence, body, hash }, index) => {
          if (sequence !== index + 1 || typeof body !== 'string' || previewDigest(body) !== hash)
            throw new Error('Invalid execution event')
          const event = ExecutionEvent.parse(JSON.parse(body))
          if (previewJson(event) !== body) throw new Error('Invalid event encoding')
          return event
        })
      if (history.length) this.#validateHistory(key, history)
      return history
    } catch (error) {
      if (error instanceof Error && 'errcode' in error) journalError(error)
      throw new PreviewError('incompatible_replay')
    }
  }

  #executionReady() {
    if (this.#execution) return true
    // A long-lived preview connection can predate the optional DAG extension.
    const objects = this.#db
      .prepare("SELECT sql FROM sqlite_schema WHERE name GLOB 'execution_*'")
      .all()
    if (!objects.length) return false
    if (
      objects.length !== executionSchema.length ||
      executionSchema.some((sql) => !objects.some((object) => object.sql === sql))
    )
      throw new PreviewError('incompatible_replay')
    this.#execution = true
    return true
  }

  #plannerBudget(runId: string, limit: number) {
    const revisions = this.#db
      .prepare("SELECT revision FROM preview_events WHERE run=? AND phase='intent' LIMIT 10")
      .all(runId)
    for (const { revision } of revisions) {
      if (typeof revision !== 'number') throw new PreviewError('incompatible_replay')
      const prior = this.#read({ runId, revision })
      if (!prior) throw new PreviewError('incompatible_replay')
      limit = Math.min(limit, prior.intent.manifest.limits.maxAttempts)
    }
    return { limit, planners: revisions.length }
  }

  #attemptBudget(runId: string, limit: number, additional: number, reserveReview = false) {
    let authors = 0
    if (this.#executionReady()) {
      const rows = this.#db
        .prepare('SELECT revision FROM execution_events WHERE run=? AND sequence=1 LIMIT 2')
        .all(runId)
      const executionRevision = rows[0]?.revision
      if (rows.length) {
        if (rows.length !== 1 || typeof executionRevision !== 'number')
          throw new PreviewError('incompatible_replay')
        const key = { runId, revision: executionRevision }
        const outcome = this.#read(key)?.outcome
        if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
        limit = Math.min(limit, outcome.plan.limits.maxAttempts)
        authors = this.#history(key).filter(
          (event) => event.kind === 'reserve' && event.role === 'author',
        ).length
        const postQa = this.#deliveryHistory(key)
        const reviews = postQa.filter(({ kind }) => kind === 'review_intent').length
        const fixes = postQa.filter(({ kind }) => kind === 'correction_intent').length
        authors += reviews + fixes
        reserveReview = reviews <= fixes
      }
    }
    const budget = this.#plannerBudget(runId, limit)
    if (budget.planners + authors + additional + Number(reserveReview) > budget.limit)
      throw new PreviewError('budget')
  }

  #validateHistory(key: PreviewKey, history: ExecutionEvent[]) {
    const outcome = this.#read(key)?.outcome
    if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
    validateExecution(history, outcome.plan)
  }

  #executionPreview(key: PreviewKey, latest: number | null, expectedPlan: string) {
    const prior = this.#read(key)
    if (!prior) throw new PreviewError('unknown_preview')
    if (latest !== key.revision || prior.outcome?.kind !== 'proposal')
      throw new PreviewError('revision_conflict')
    if (prior.outcome.planDigest !== expectedPlan) throw new PreviewError('digest_mismatch')
    if (!prior.confirmation) throw new PreviewError('preview_unconfirmed')
  }

  execution(key: PreviewKey, expectedPlan?: string) {
    return this.#runTransaction(key.runId, 'DEFERRED', (latest) => {
      if (expectedPlan !== undefined) this.#executionPreview(key, latest, expectedPlan)
      return this.#history(key)
    })
  }

  executionChange(
    key: PreviewKey,
    change: (history: ExecutionEvent[]) => ExecutionEvent | undefined,
    expectedPlan?: string,
  ) {
    return this.#runTransaction(key.runId, 'IMMEDIATE', (latest) => {
      const history = this.#history(key)
      if (expectedPlan !== undefined) this.#executionPreview(key, latest, expectedPlan)
      const next = change(history)
      if (!next) return history
      const parsed = ExecutionEvent.parse(next)
      if (parsed.kind === 'authorize') {
        const other = this.#db
          .prepare('SELECT 1 FROM execution_events WHERE run=? LIMIT 1')
          .get(key.runId)
        if (other) throw new PreviewError('revision_conflict')
        const outcome = this.#read(key)?.outcome
        if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
        this.#attemptBudget(
          key.runId,
          outcome.plan.limits.maxAttempts,
          outcome.plan.nodes.length,
          true,
        )
      } else if (parsed.kind === 'reserve' && parsed.role === 'author') {
        const outcome = this.#read(key)?.outcome
        if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
        this.#attemptBudget(key.runId, outcome.plan.limits.maxAttempts, 1)
      }
      const events = [...history, parsed]
      this.#validateHistory(key, events)
      const body = previewJson(parsed)
      this.#db
        .prepare('INSERT INTO execution_events VALUES (?,?,?,?,?)')
        .run(key.runId, key.revision, history.length + 1, body, previewDigest(body))
      return events
    })
  }

  #deliveryReady() {
    const objects = this.#db
      .prepare("SELECT sql FROM sqlite_schema WHERE name GLOB 'delivery_*'")
      .all()
    if (!objects.length) return false
    if (
      objects.length !== deliverySchema.length ||
      deliverySchema.some((sql) => !objects.some((object) => object.sql === sql))
    )
      throw new PreviewError('incompatible_replay')
    return true
  }

  #validateDelivery(key: PreviewKey, events: DeliveryEvent[]) {
    const record = this.#read(key)
    const execution = this.#history(key)
    const grant = execution[0]
    if (
      record?.outcome?.kind !== 'proposal' ||
      !record.confirmation ||
      grant?.kind !== 'authorize' ||
      grant.at < record.confirmation.at ||
      grant.expiresAt !==
        Math.min(
          grant.at + record.outcome.plan.limits.executionMs,
          record.confirmation.at + 900_000,
        )
    )
      throw new PreviewError('incompatible_replay')
    try {
      const { reviews, fixes, halt } = validateDelivery(
        events,
        execution,
        record.outcome.plan,
        record.intent,
      )
      const authors = execution.filter(
        (event) => event.kind === 'reserve' && event.role === 'author',
      ).length
      const { limit, planners } = this.#plannerBudget(
        key.runId,
        record.outcome.plan.limits.maxAttempts,
      )
      if (planners + authors + reviews + fixes + Number(!halt && reviews <= fixes) > limit)
        throw new Error('Invalid shared attempt count')
    } catch {
      throw new PreviewError('incompatible_replay')
    }
  }

  #deliveryHistory(key: PreviewKey) {
    if (!this.#deliveryReady()) return []
    const events = this.#db
      .prepare(
        'SELECT sequence,body,hash FROM delivery_events WHERE run=? AND revision=? ORDER BY sequence',
      )
      .all(key.runId, key.revision)
      .map(({ sequence, body, hash }, index) => {
        if (sequence !== index + 1 || typeof body !== 'string' || previewDigest(body) !== hash)
          throw new PreviewError('incompatible_replay')
        const parsed = DeliveryEvent.safeParse(JSON.parse(body))
        if (!parsed.success || previewJson(parsed.data) !== body)
          throw new PreviewError('incompatible_replay')
        return parsed.data
      })
    if (events.length) this.#validateDelivery(key, events)
    return events
  }

  delivery(key: PreviewKey, expectedPlan?: string) {
    return this.#runTransaction(key.runId, 'DEFERRED', (latest) => {
      if (expectedPlan !== undefined) this.#executionPreview(key, latest, expectedPlan)
      return this.#deliveryHistory(key)
    })
  }

  deliveryCanCorrect(key: PreviewKey) {
    return this.#runTransaction(key.runId, 'DEFERRED', () => {
      const outcome = this.#read(key)?.outcome
      if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
      try {
        this.#attemptBudget(key.runId, outcome.plan.limits.maxAttempts, 2)
        return true
      } catch (error) {
        if (error instanceof PreviewError && error.reason === 'budget') return false
        throw error
      }
    })
  }

  deliveryChange(
    key: PreviewKey,
    change: (history: DeliveryEvent[]) => DeliveryEvent | undefined,
    expectedPlan?: string,
  ) {
    return this.#runTransaction(key.runId, 'IMMEDIATE', (latest) => {
      const history = this.#deliveryHistory(key)
      if (expectedPlan !== undefined) this.#executionPreview(key, latest, expectedPlan)
      const next = change(history)
      if (!next) return history
      const parsed = DeliveryEvent.parse(next)
      if (parsed.kind === 'review_intent' || parsed.kind === 'correction_intent') {
        const outcome = this.#read(key)?.outcome
        if (outcome?.kind !== 'proposal') throw new PreviewError('incompatible_replay')
        this.#attemptBudget(
          key.runId,
          outcome.plan.limits.maxAttempts,
          parsed.kind === 'correction_intent' ? 2 : 0,
        )
      }
      const events = [...history, parsed]
      this.#validateDelivery(key, events)
      const body = previewJson(parsed)
      this.#db
        .prepare('INSERT INTO delivery_events VALUES (?,?,?,?,?)')
        .run(key.runId, key.revision, events.length, body, previewDigest(body))
      return events
    })
  }

  reserve(raw: PreviewIntentV1) {
    const intent = PreviewIntentV1.parse(raw)
    const key = { runId: intent.context.runId, revision: intent.context.revision }
    return this.#runTransaction(key.runId, 'IMMEDIATE', (latest) => {
      const prior = this.#read(key)
      if (prior) {
        if (previewJson(prior.intent) !== previewJson(intent))
          throw new PreviewError('revision_conflict')
        return false
      }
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
      if (
        this.#deliveryReady() &&
        this.#db
          .prepare(
            "SELECT 1 FROM delivery_events WHERE run=? AND json_extract(body,'$.kind')='decision' LIMIT 1",
          )
          .get(key.runId)
      )
        throw new PreviewError('revision_conflict')
      this.#attemptBudget(key.runId, intent.manifest.limits.maxAttempts, 1)
      this.#append(key, 'intent', intent)
      this.#read(key)
      return true
    })
  }

  finish(raw: PreviewKey, outcome: PreviewOutcomeV1) {
    const key = PreviewKey.parse(raw)
    return this.#runTransaction(key.runId, 'IMMEDIATE', () => {
      const prior = this.#read(key)
      if (!prior || prior.outcome) throw new PreviewError('revision_conflict')
      this.#append(key, 'outcome', PreviewOutcomeV1.parse(outcome))
      return this.#response(key)
    })
  }

  response(raw: PreviewKey, includeConfirmation = false): PreviewResponseV1 {
    const key = PreviewKey.parse(raw)
    return this.#runTransaction(key.runId, 'DEFERRED', () =>
      this.#response(key, includeConfirmation),
    )
  }

  #response(key: PreviewKey, includeConfirmation = false): PreviewResponseV1 {
    const record = this.#read(key)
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
    return this.#runTransaction(PreviewId.parse(runId), 'DEFERRED', (latest) => {
      if (latest === null) throw new PreviewError('unknown_preview')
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
          events = this.#read({ runId, revision })?.receipts ?? []
          byRevision.set(revision, events)
        }
        const receipt = events.find((event) => event.sequence === sequence)
        if (!receipt) throw new PreviewError('incompatible_replay')
        return receipt
      })
      return PreviewResponseV1.parse({ kind: 'result', status: 'preview_events', receipts })
    })
  }

  confirm(raw: PreviewKey, planDigest: string) {
    const key = PreviewKey.parse(raw)
    return this.#runTransaction(key.runId, 'IMMEDIATE', (latest) => {
      const prior = this.#read(key)
      if (!prior) throw new PreviewError('unknown_preview')
      if (latest !== key.revision || prior.outcome?.kind !== 'proposal')
        throw new PreviewError('revision_conflict')
      if (prior.outcome.planDigest !== planDigest) throw new PreviewError('digest_mismatch')
      if (!prior.confirmation)
        this.#append(key, 'confirmation', { version: 1, planDigest, at: this.clock() })
      return this.#response(key, true)
    })
  }
}
