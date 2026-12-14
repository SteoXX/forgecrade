import assert from 'node:assert/strict'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { checkCodexVersion } from '../t3-session.js'

test('version discovery discards helper files on success and unsupported versions', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'version-peer-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const cli = join(dir, 'peer')
  const seen = new Set<string>()
  for (const version of ['0.177.1', 'unsupported']) {
    writeFileSync(
      cli,
      [
        '#!/bin/sh',
        'set -eu',
        'test "$1" = --version',
        'test "$PWD" = "$HOME"',
        'if printenv FORGECRADE_CODEX_AUTH >/dev/null; then exit 1; fi',
        'echo "$HOME" > "$0.home"',
        'mkdir -p "$HOME/.codex/tmp"',
        'echo synthetic > "$HOME/.codex/tmp/helper"',
        'echo codex-cli ' + version,
      ].join('\n'),
      { mode: 0o700 },
    )
    const result = checkCodexVersion(cli, new AbortController().signal)
    if (version === 'unsupported') await assert.rejects(result, /Unsupported Codex release/)
    else await result
    const home = readFileSync(cli + '.home', 'utf8').trim()
    assert.ok(home && home !== dir && !existsSync(home))
    seen.add(home)
  }
  assert.equal(seen.size, 2)
})
