import type { DeviceSetup } from '@/lib/useDeviceSetup'
import { Field } from './Field'
import { NewSecretFields } from './NewSecretFields'
import { ReplaceKeysNotice } from './ReplaceKeysNotice'

interface DeviceSetupFieldsProps {
  setup: DeviceSetup
  passphraseLabel?: string
}

/** Device name and passphrase for keys kept in this browser. */
export function DeviceSetupFields({ setup, passphraseLabel = 'Device passphrase' }: DeviceSetupFieldsProps) {
  return (
    <>
      {setup.existing && (
        <ReplaceKeysNotice existing={setup.existing} accepted={setup.replace} onAccept={setup.setReplace} />
      )}
      <Field
        label="Device name"
        required
        maxLength={64}
        value={setup.deviceName}
        onChange={(e) => setup.setDeviceName(e.target.value)}
        hint="Helps you recognise this browser in your device list."
      />
      <NewSecretFields
        label={passphraseLabel}
        value={setup.passphrase}
        onChange={setup.setPassphrase}
        error={setup.passphraseError}
        hint="Unlocks your keys on this device. At least 12 characters; zid cannot reset it."
      />
    </>
  )
}
