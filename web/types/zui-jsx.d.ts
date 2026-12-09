// A few ZUI components annotate return types with the global `JSX`
// namespace, which @types/react 19 no longer declares. Only the zui type
// project (tsconfig.zui.json) includes this file; the app does not need it.
import type { JSX as ReactJSX } from 'react'

declare global {
  namespace JSX {
    type Element = ReactJSX.Element
  }
}
