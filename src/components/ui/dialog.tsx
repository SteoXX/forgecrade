import * as Dialog from '@radix-ui/react-dialog'
import { X } from 'lucide-react'
import type { ReactNode } from 'react'
import { Button } from './button'

export function Modal({
  title,
  hint,
  children,
  onClose,
}: {
  title: string
  hint: string
  children: ReactNode
  onClose: () => void
}) {
  return (
    <Dialog.Root
      open
      onOpenChange={(open) => {
        if (!open) onClose()
      }}
    >
      <Dialog.Portal container={document.getElementById('portal')}>
        <Dialog.Overlay className="shade" />
        <Dialog.Content className="modal" onCloseAutoFocus={(e) => e.preventDefault()}>
          <Dialog.Title>{title}</Dialog.Title>
          <Dialog.Description className="muted">{hint}</Dialog.Description>
          {children}
          <Dialog.Close asChild>
            <Button
              variant="ghost"
              size="icon"
              className="absolute right-4 top-4"
              aria-label="Chiudi"
            >
              <X />
            </Button>
          </Dialog.Close>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
