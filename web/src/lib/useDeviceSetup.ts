import { useState } from 'react'
import type { NewSecretValue } from '@/components/NewSecretFields'
import { defaultDeviceName } from './format'
import { newSecretProblem } from './newSecret'
import { vaultSummary, type VaultSummary } from '@/session/storage'

const EMPTY: NewSecretValue = { secret: '', confirm: '' }

export interface DeviceSetup {
  existing: VaultSummary | null
  replace: boolean
  setReplace: (replace: boolean) => void
  deviceName: string
  setDeviceName: (name: string) => void
  passphrase: NewSecretValue
  setPassphrase: (value: NewSecretValue) => void
  passphraseError: string | null
  /** True while saved keys would be replaced without the user's consent. */
  blocked: boolean
  /** Check the passphrase policy; shows the problem and returns false if any. */
  validate: () => Promise<boolean>
}

/** State of a form that sets up self-custody keys in this browser. */
export function useDeviceSetup(): DeviceSetup {
  const [existing] = useState(() => vaultSummary())
  const [replace, setReplace] = useState(false)
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName())
  const [passphrase, setPassphrase] = useState<NewSecretValue>(EMPTY)
  const [passphraseError, setPassphraseError] = useState<string | null>(null)

  const validate = async () => {
    const problem = await newSecretProblem(passphrase.secret, passphrase.confirm)
    setPassphraseError(problem)
    return problem === null
  }

  return {
    existing,
    replace,
    setReplace,
    deviceName,
    setDeviceName,
    passphrase,
    setPassphrase,
    passphraseError,
    blocked: existing !== null && !replace,
    validate,
  }
}
