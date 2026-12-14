import { spawnSync } from 'node:child_process'
import { PreviewBriefV1, PreviewManifestV1, type PreviewKey } from '@forgecrade/contracts'
import { PreviewError, previewDigest, previewJson } from '@forgecrade/domain'
import { env } from '@forgecrade/runtime'
import type { DagProfile } from '../../dag.js'
import { dagGitCommand } from '../../work-git.js'
import { readCommit, seedCoda, visible, type CaseId } from './fixture.js'
import { check, expectedSuiteDigest, manifest } from './oracle.js'

const checkTimeoutMs = 15_000
const signatures = [
  'select(jobs, status) restituisce i lavori filtrati in ordine di ingresso. Senza status restituisce tutti i lavori.',
  'summarize(jobs) restituisce {ids,minutes} sui lavori già filtrati. ids(jobs) conserva il comportamento legacy.',
] as const

export function codaInputs(caseId: CaseId, project: string, key: PreviewKey) {
  const fixture = manifest(caseId)
  const brief = PreviewBriefV1.parse({
    version: 1,
    ...key,
    project,
    branch: 'main',
    caseId,
    baseSha: fixture.case.baseSha,
    objective: fixture.brief.request,
    constraints: [fixture.brief.constraints, ...(caseId === 'q1' ? signatures : [])],
    criteria: Object.entries(fixture.brief.criteria).map(([id, text]) => ({ id, text })),
  })
  const policy = PreviewManifestV1.parse({
    version: 1,
    profile: 'm17-preview-v1',
    caseId,
    environmentDigest: fixture.case.environmentDigest,
    source: { briefDigest: fixture.case.briefDigest, suiteDigest: fixture.case.suiteDigest },
    suites: {
      visibleDigest: fixture.suite.suites.visible,
      sealedDigest: fixture.suite.suites.sealed,
    },
    files: fixture.suite.files.map((path) => ({ path, writable: true })),
    checks: Object.entries(visible).map(([id, argv]) => ({
      id,
      argv: ['node', ...argv],
      timeoutMs: checkTimeoutMs,
    })),
    limits: {
      maxNodes: 3,
      maxAuthors: 2,
      maxAttempts: 9,
      maxCorrections: 2,
      planningMs: 180_000,
      executionMs: 720_000,
    },
  })
  return { brief, manifest: policy }
}

export function codaDagAvailable() {
  return (
    process.platform === 'linux' &&
    process.arch === 'x64' &&
    spawnSync(
      '/usr/bin/bwrap',
      [
        '--unshare-all',
        '--clearenv',
        '--ro-bind',
        '/usr',
        '/usr',
        '--symlink',
        'usr/lib',
        '/lib',
        '--symlink',
        'usr/lib64',
        '/lib64',
        '--dir',
        '/runtime',
        '--ro-bind',
        process.execPath,
        '/runtime/node',
        '/usr/bin/prlimit',
        '--cpu=4',
        '--as=2147483648',
        '--nproc=1024',
        '--',
        '/runtime/node',
        '--version',
      ],
      { env, stdio: 'ignore', timeout: 5000 },
    ).status === 0
  )
}

export function codaDagProfile(caseId: string): DagProfile {
  if (caseId !== 'q1' && caseId !== 'q2') throw new PreviewError('outside_scope')
  return {
    validate(intent) {
      const { context } = intent
      const input = codaInputs(caseId, intent.project, {
        runId: context.runId,
        revision: context.revision,
      })
      const { brief, manifest: policy } = input
      const fixture = manifest(caseId)
      if (
        context.case.baseSha !== fixture.case.baseSha ||
        intent.branch !== brief.branch ||
        context.case.briefDigest !== previewDigest(previewJson(brief)) ||
        context.case.suiteDigest !== previewDigest(previewJson(policy)) ||
        previewJson(intent.manifest) !== previewJson(policy) ||
        context.objective !== brief.objective ||
        previewJson(context.constraints) !== previewJson(brief.constraints) ||
        previewJson(context.criteria) !== previewJson(brief.criteria) ||
        context.files.some(({ path, digest }) => fixture.fixtureHashes[path] !== digest)
      )
        throw new PreviewError('plan_binding')
      if (!codaDagAvailable()) throw new PreviewError('execution_unavailable')
    },
    seed(repo, signal, guard) {
      return seedCoda(
        repo,
        async (args) =>
          (
            await dagGitCommand(
              repo,
              [
                '-c',
                'user.name=Coda',
                '-c',
                'user.email=coda@example.invalid',
                '-c',
                'commit.gpgSign=false',
                ...args,
              ],
              signal,
            )
          )
            .toString()
            .trimEnd(),
        guard,
      )
    },
    aggregateChecks: ['unit', 'cli', 'legacy'],
    timeout: () => checkTimeoutMs,
    async check(git, sha, id, signal, guard, lockFd) {
      if (id !== 'unit' && id !== 'cli' && id !== 'legacy' && id !== 'sealed')
        throw new PreviewError('check_scope')
      const files = id === 'unit' || id === 'cli' ? visible[id].slice(1) : []
      const hashes = new Map(
        await Promise.all(
          files.map(async (path) => [path, previewDigest(await git.read(sha, path))] as const),
        ),
      )
      await guard()
      const { receipt } = await check(git.repo, sha, caseId, id, signal, guard, lockFd)
      if (
        (receipt.status === 'pass' || receipt.status === 'fail') &&
        receipt.suiteDigest !== expectedSuiteDigest(caseId, id, (path) => hashes.get(path))
      )
        throw new PreviewError('digest_mismatch')
      return receipt
    },
    async verifyQa(repo, sha, receipts, signal, allowFailure = false) {
      const snapshot = await readCommit(repo, sha, signal)
      for (const receipt of receipts) {
        const id = receipt.checkId
        if (id !== 'unit' && id !== 'cli' && id !== 'legacy' && id !== 'sealed')
          throw new PreviewError('check_scope')
        const digest = expectedSuiteDigest(caseId, id, (path) => {
          const bytes = snapshot.get(path)
          return bytes && previewDigest(bytes)
        })
        if (
          (receipt.status !== 'pass' && !(allowFailure && receipt.status === 'fail')) ||
          receipt.caseId !== caseId ||
          receipt.candidateSha !== sha ||
          receipt.suiteDigest !== digest
        )
          throw new PreviewError('digest_mismatch')
      }
      return snapshot
    },
  }
}
