/** zid's mark: an outlined square with a Z through it, drawn in the text colour. */
export function LogoMark({ className = 'wordmark-mark' }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 32 32" fill="none" aria-hidden="true" focusable="false">
      <rect x="1" y="1" width="30" height="30" stroke="currentColor" strokeOpacity="0.35" strokeWidth="1.5" />
      <path
        d="M9.5 10h13l-13 12h13"
        stroke="currentColor"
        strokeWidth="2.5"
        strokeLinecap="square"
        strokeLinejoin="miter"
      />
    </svg>
  )
}

/** The mark and the name, set like machina-2's wordmark. */
export function Wordmark() {
  return (
    <span className="wordmark">
      <LogoMark />
      <span className="wordmark-name">zid</span>
    </span>
  )
}
