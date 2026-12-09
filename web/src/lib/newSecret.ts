import { checkPassword } from './passwordPolicy'

/** Problem with a new secret and its confirmation, or null when acceptable. */
export async function newSecretProblem(secret: string, confirm: string, email?: string): Promise<string | null> {
  if (secret !== confirm) return 'The two entries do not match.'
  return checkPassword(secret, email)
}
