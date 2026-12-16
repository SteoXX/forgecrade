// One bounded process per manual restore. Never open a listener or a provider.
import { Registration, SnapshotRequest } from '@forgecrade/contracts'
import { restore } from './archive.js'
process.umask(0o077)
try {
  const id = SnapshotRequest.shape.digest.parse(process.argv[2])
  const scope = Registration.shape.root.parse(process.argv[3])
  process.stdout.write(JSON.stringify(restore(process.cwd(), id, scope)))
} catch {
  process.exitCode = 1
}
