import type { ReactNode } from 'react'
import { Link, type LinkProps } from 'react-router-dom'
import { Button as ZuiButton } from '@cypher-asi/zui'
import { buttonLayoutClass, ZUI_VARIANT, type ButtonSize, type ButtonVariant } from './Button'

interface ButtonLinkProps extends Omit<LinkProps, 'className' | 'children'> {
  variant?: ButtonVariant
  size?: ButtonSize
  block?: boolean
  children: ReactNode
}

/** A router link drawn as a ZUI Button: navigation that looks like an action. */
export function ButtonLink({ variant = 'primary', size = 'md', block, children, ...link }: ButtonLinkProps) {
  const layout = buttonLayoutClass(variant, size, block)
  return (
    <Link {...link} className={['button-link', layout].filter(Boolean).join(' ')}>
      <ZuiButton
        as="span"
        variant={ZUI_VARIANT[variant]}
        size={size === 'sm' ? 'sm' : 'md'}
        dimUnselected={false}
        className={layout || undefined}
      >
        {children}
      </ZuiButton>
    </Link>
  )
}
