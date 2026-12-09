import { useEffect, useState } from 'react'
import { Button, type ButtonSize } from './Button'

interface CopyButtonProps {
  value: string
  label?: string
  /** `sm` (default) beside a value; `md` among a form's buttons. */
  size?: ButtonSize
}

export function CopyButton({ value, label = 'Copy', size = 'sm' }: CopyButtonProps) {
  const [copied, setCopied] = useState<boolean | null>(null)

  useEffect(() => {
    if (copied === null) return
    const timer = setTimeout(() => setCopied(null), 2000)
    return () => clearTimeout(timer)
  }, [copied])

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value)
      setCopied(true)
    } catch {
      setCopied(false)
    }
  }

  return (
    <Button variant="secondary" size={size} onClick={copy} aria-live="polite">
      {copied === true ? 'Copied' : copied === false ? 'Copy failed' : label}
    </Button>
  )
}
