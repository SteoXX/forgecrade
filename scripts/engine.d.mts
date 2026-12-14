export function inspectEngine(live?: boolean, purpose?: 'inspect' | 'launch'): string
export function probeSandbox(): void
export function report(error: unknown): void
export function browserPath(): string
export function probeLoopback(): Promise<boolean>
