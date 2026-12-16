import { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import { boardFixture } from './board-fixture.js'

test('Recovery and Invoice can coexist across restart and report a busy slot', async ({
  request,
}, info) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-boards-'))
  const recovery = boardFixture(join(root, 'recovery'), info, 'project', 'controlled')
  const invoice = boardFixture(join(root, 'invoice'), info, 't3', 'unknown')
  const duplicate = boardFixture(join(root, 'duplicate'), info, 't3', 'unknown')
  try {
    mkdirSync(join(root, 'recovery', 'projects'), { recursive: true })
    expect(invoice.base).not.toEqual(recovery.base)
    await recovery.start()
    await invoice.start()
    await invoice.stop('SIGKILL')
    await invoice.start()
    await expect(duplicate.start()).rejects.toThrow(
      't3 fixture before READY (port ' +
        new URL(invoice.base).port +
        ', launch 1): EADDRINUSE, exit 1, signal null',
    )
    for (const { base } of [recovery, invoice]) {
      const response = await request.get(base)
      expect(response.status()).toBe(200)
    }
  } finally {
    await Promise.all([duplicate.stop(), invoice.stop(), recovery.stop()])
    rmSync(root, { recursive: true, force: true })
  }
})
