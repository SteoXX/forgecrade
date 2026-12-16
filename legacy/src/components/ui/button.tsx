// Adapted from the shadcn/ui button pattern (MIT), with project tokens.
import type { ComponentProps } from 'react'
import { Slot } from '@radix-ui/react-slot'
import { cva, type VariantProps } from 'class-variance-authority'
import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'

export const cn = (...args: ClassValue[]) => twMerge(clsx(args))
const style = cva(
  'btn inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap rounded-lg font-medium disabled:pointer-events-none disabled:opacity-50',
  {
    variants: {
      variant: { default: 'solid', accent: 'accent', outline: 'outline-btn', ghost: 'ghost' },
      size: {
        default: 'h-10 px-4 text-sm',
        lg: 'h-12 px-5 text-[15px]',
        sm: 'h-8 px-3 text-[13px]',
        icon: 'size-9',
      },
    },
    defaultVariants: { variant: 'default', size: 'default' },
  },
)
type Props = ComponentProps<'button'> & VariantProps<typeof style> & { asChild?: boolean }
export function Button({ className, variant, size, asChild, ...props }: Props) {
  const Tag = asChild ? Slot : 'button'
  return <Tag data-slot="button" className={cn(style({ variant, size }), className)} {...props} />
}
