import type { ButtonHTMLAttributes, ReactNode } from 'react'
import { Button as ZuiButton, Spinner } from '@cypher-asi/zui'

export type ButtonVariant = 'primary' | 'secondary' | 'danger' | 'link'
export type ButtonSize = 'md' | 'sm'

/** The ZUI Button variant each app variant is drawn as (primary is neutral, as in machina-2). */
export const ZUI_VARIANT = {
  primary: 'primary',
  secondary: 'secondary',
  danger: 'danger',
  link: 'transparent',
} as const

/** Class names that style and size a ZUI button in the layout (styles.css). */
export function buttonLayoutClass(variant: ButtonVariant, size: ButtonSize, block?: boolean): string {
  const small = size === 'sm' || variant === 'link'
  return ['btn', `btn-${variant}`, small ? 'btn-sm button-compact' : '', block ? 'button-block' : '']
    .filter(Boolean)
    .join(' ')
}

interface ButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> {
  variant?: ButtonVariant
  /** `sm` for actions inside rows and headers; it drops ZUI's minimum width. */
  size?: ButtonSize
  block?: boolean
  busy?: boolean
  children?: ReactNode
}

/**
 * A ZUI Button. Defaults to `type="button"` (ZUI's does not), so a button
 * never submits a form by accident; `busy` disables it and shows a spinner.
 */
export function Button({
  variant = 'primary',
  size = 'md',
  block,
  busy,
  disabled,
  className,
  type,
  children,
  ...rest
}: ButtonProps) {
  const classes = [buttonLayoutClass(variant, size, block), className ?? ''].filter(Boolean).join(' ')
  return (
    <ZuiButton
      {...rest}
      type={type ?? 'button'}
      variant={ZUI_VARIANT[variant]}
      size={size === 'sm' || variant === 'link' ? 'sm' : 'md'}
      dimUnselected={false}
      className={classes}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      icon={busy ? <Spinner size="sm" aria-hidden="true" /> : undefined}
    >
      {children}
    </ZuiButton>
  )
}
