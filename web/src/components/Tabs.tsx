import { useId, useRef, type KeyboardEvent, type ReactNode } from 'react'
import { Button } from '@cypher-asi/zui'

export interface TabItem<T extends string> {
  id: T
  label: string
}

interface TabsProps<T extends string> {
  /** Names the tab list, such as "Sign-in method". */
  label: string
  tabs: readonly TabItem<T>[]
  selected: T
  onSelect: (id: T) => void
  /** The selected tab's panel. */
  children: ReactNode
}

/**
 * Tabs drawn with ZUI Buttons. ZUI's own Tabs has no tab roles, so this
 * keeps the WAI-ARIA tabs pattern: tablist, tab, tabpanel, arrow keys.
 */
export function Tabs<T extends string>({ label, tabs, selected, onSelect, children }: TabsProps<T>) {
  const baseId = useId()
  const listRef = useRef<HTMLDivElement>(null)
  const tabId = (id: T) => `${baseId}-tab-${id}`

  const onKeyDown = (event: KeyboardEvent) => {
    const step = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0
    const index = tabs.findIndex((t) => t.id === selected)
    let next = step === 0 ? -1 : (index + step + tabs.length) % tabs.length
    if (event.key === 'Home') next = 0
    if (event.key === 'End') next = tabs.length - 1
    const target = tabs[next]
    if (!target) return
    event.preventDefault()
    onSelect(target.id)
    listRef.current?.querySelector<HTMLElement>(`#${CSS.escape(tabId(target.id))}`)?.focus()
  }

  return (
    <>
      <div ref={listRef} className="tabs" role="tablist" aria-label={label} onKeyDown={onKeyDown}>
        {tabs.map((t) => (
          <Button
            key={t.id}
            id={tabId(t.id)}
            type="button"
            role="tab"
            variant="ghost"
            size="sm"
            className="button-compact"
            selected={selected === t.id}
            // Full opacity: ZUI dims unselected buttons below AA contrast at 12px.
            dimUnselected={false}
            aria-selected={selected === t.id}
            aria-controls={`${baseId}-panel`}
            tabIndex={selected === t.id ? 0 : -1}
            onClick={() => onSelect(t.id)}
          >
            {t.label}
          </Button>
        ))}
      </div>
      {/* Not labelled by its tab: a panel named "Email" would clash with the email field's label. */}
      <div role="tabpanel" id={`${baseId}-panel`}>
        {children}
      </div>
    </>
  )
}
