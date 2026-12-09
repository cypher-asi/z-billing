import { useContext } from 'react'
import { EmailStatusContext, type EmailStatusApi } from './EmailStatusContext'

/** The signed-in identity's email status; must be used inside EmailStatusProvider. */
export function useEmailStatus(): EmailStatusApi {
  const api = useContext(EmailStatusContext)
  if (!api) throw new Error('useEmailStatus must be used inside EmailStatusProvider')
  return api
}
