import { workFiles, workSeed } from '@forgecrade/contracts'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

export function repository(root: string, name: string) {
  const repo = join(root, name)
  mkdirSync(repo, { recursive: true })
  const git = (...args: string[]) =>
    execFileSync('git', args, {
      cwd: repo,
      encoding: 'utf8',
      env: {
        PATH: '/usr/bin:/bin',
        GIT_CONFIG_NOSYSTEM: '1',
        GIT_CONFIG_GLOBAL: '/dev/null',
        GIT_OPTIONAL_LOCKS: '0',
      },
    }).trimEnd()
  const file = join(repo, 'index.mjs')
  git('init', '-q', '--template=', '-b', 'main')
  writeFileSync(file, 'export const format = s => s.trim()\n')
  writeFileSync(
    join(repo, 'index.test.mjs'),
    `import test from 'node:test'
import assert from 'node:assert/strict'
import {format} from './index.mjs'
test('trim',()=>assert.equal(format(' a '),'a'))
`,
  )
  writeFileSync(
    join(repo, 'build.mjs'),
    `import {writeFileSync} from 'node:fs'
import {format} from './index.mjs'
writeFileSync('/output/result.txt',format(' a '))
`,
  )
  git('add', '.')
  git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', name)
  git('branch', 'release')
  writeFileSync(file, '// draft\n')
  writeFileSync(join(repo, 'notes.txt'), 'local notes')
  const snapshot = () => [
    git('show-ref'),
    git('symbolic-ref', 'HEAD'),
    git('remote'),
    git('status', '--porcelain'),
    readFileSync(join(repo, '.git/index'), 'hex'),
    readFileSync(file, 'utf8'),
    readFileSync(join(repo, 'notes.txt'), 'utf8'),
  ]
  return { repo, git, snapshot, sha: git('rev-parse', 'HEAD') }
}
export function namespacesAvailable() {
  return (
    spawnSync('bwrap', [
      '--unshare-all',
      '--ro-bind',
      '/usr',
      '/usr',
      '--symlink',
      'usr/lib',
      '/lib',
      '--symlink',
      'usr/lib64',
      '/lib64',
      '/usr/bin/true',
    ]).status === 0
  )
}

export function textRepository(root: string, name: string) {
  const sample = repository(root, name)
  sample.git('rm', '-q', 'build.mjs')
  for (const [i, file] of workFiles.entries())
    writeFileSync(join(sample.repo, file), workSeed[i] ?? '')
  sample.git('add', '--', ...workFiles)
  sample.git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '-qm',
    'Text formatting seed',
  )
  const sha = sample.git('rev-parse', 'HEAD')
  writeFileSync(join(sample.repo, 'index.mjs'), '// local draft\n')
  return { ...sample, sha }
}

export function labelRepository(root: string, name: string) {
  const sample = repository(root, name)
  sample.git('rm', '--cached', '-q', '--', 'index.mjs', 'index.test.mjs', 'build.mjs')
  const module = join(sample.repo, 'label.mjs')
  writeFileSync(module, 'export const format = text => text;\n')
  writeFileSync(join(sample.repo, 'label.test.mjs'), '// Test for the label formatter\n')
  sample.git('add', '--', 'label.mjs', 'label.test.mjs')
  sample.git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '-qm',
    'Initial labels',
  )
  const sha = sample.git('rev-parse', 'HEAD')
  writeFileSync(module, '// draft label\n')
  return { ...sample, sha, snapshot: () => [...sample.snapshot(), readFileSync(module, 'utf8')] }
}
