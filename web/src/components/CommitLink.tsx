import { commitUrl, shortSha, type BuildCommit } from '@/lib/commit'

interface CommitLinkProps {
  commit?: BuildCommit
}

/** The commit this build came from, linked to GitHub; "dev" without a sha. */
export function CommitLink({ commit = __BUILD_COMMIT__ }: CommitLinkProps) {
  if (!commit.sha) {
    return (
      <span className="footer-commit" title="Development build">
        dev
      </span>
    )
  }
  const short = shortSha(commit.sha)
  const href = commitUrl(commit)
  if (!href) {
    return (
      <span className="footer-commit" title={`Commit ${commit.sha}`}>
        {short}
      </span>
    )
  }
  return (
    <a
      className="footer-commit"
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      title={`Commit ${commit.sha}`}
      aria-label={`Commit ${short} on GitHub (opens in a new tab)`}
    >
      {short}
    </a>
  )
}
