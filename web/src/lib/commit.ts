// The git commit the app was built from. vite.config.ts resolves it at build
// time with resolveBuildCommit and inlines it as __BUILD_COMMIT__; this file
// stays free of Node APIs so the browser bundle and tests share it.

export interface BuildCommit {
  /** Full 40-character commit sha, or null for a build without one. */
  sha: string | null
  /** https://github.com/<owner>/<repo>, or null when the repo is unknown. */
  repoUrl: string | null
}

export type BuildEnv = Readonly<Record<string, string | undefined>>
/** Runs `git <args>` and returns trimmed stdout, or null when git fails. */
export type GitRunner = (args: readonly string[]) => string | null

const SHA = /^[0-9a-f]{40}$/
const GITHUB_REMOTE = /^(?:https?:\/\/(?:[^@/]+@)?|ssh:\/\/git@|git@)github\.com[:/]([\w.-]+)\/([\w.-]+?)(?:\.git)?\/?$/
const NAME = /^[\w.-]+$/

/** Lowercase 40-character hex sha, or null for anything else. */
export function normalizeSha(value: string | null | undefined): string | null {
  const sha = value?.trim().toLowerCase() ?? ''
  return SHA.test(sha) ? sha : null
}

/** https://github.com/<owner>/<repo> for a GitHub remote URL (https or ssh). */
export function githubRepoUrl(remote: string | null | undefined): string | null {
  const match = GITHUB_REMOTE.exec(remote?.trim() ?? '')
  return match ? repoFromParts(match[1], match[2]) : null
}

function repoFromParts(owner: string | undefined, repo: string | undefined): string | null {
  if (!owner || !repo || !NAME.test(owner) || !NAME.test(repo)) return null
  return `https://github.com/${owner}/${repo}`
}

/**
 * The commit sha comes from Vercel's build (VERCEL_GIT_COMMIT_SHA), then
 * GitHub Actions (GITHUB_SHA), then the local checkout. The repo comes from
 * the git remote, then the same CI variables, for builds without a .git
 * directory (Vercel clones, Docker builds).
 */
export function resolveBuildCommit(env: BuildEnv, git: GitRunner): BuildCommit {
  const sha =
    normalizeSha(env.VERCEL_GIT_COMMIT_SHA) ??
    normalizeSha(env.GITHUB_SHA) ??
    normalizeSha(git(['rev-parse', 'HEAD']))
  if (!sha) return { sha: null, repoUrl: null }
  const repoUrl =
    githubRepoUrl(git(['remote', 'get-url', 'origin'])) ??
    repoFromParts(env.VERCEL_GIT_REPO_OWNER, env.VERCEL_GIT_REPO_SLUG) ??
    githubRepoUrl(env.GITHUB_REPOSITORY && `https://github.com/${env.GITHUB_REPOSITORY}`)
  return { sha, repoUrl }
}

/** Name of the file CI writes next to vite.config.ts before a Vercel deploy. */
export const BUILD_COMMIT_FILE = '.build-commit'

const BUILD_COMMIT_KEYS = new Set(['GITHUB_SHA', 'GITHUB_REPOSITORY'])

/**
 * Reads the KEY=VALUE lines of BUILD_COMMIT_FILE. Vercel does not pass the
 * CLI's --build-env values into the Dockerfile.vercel build, so CI writes the
 * commit into the uploaded files instead. Only GITHUB_SHA and
 * GITHUB_REPOSITORY are read; anything else is ignored.
 */
export function parseBuildCommitFile(text: string | null): BuildEnv {
  const env: Record<string, string> = {}
  for (const line of text?.split('\n') ?? []) {
    const eq = line.indexOf('=')
    const key = line.slice(0, eq).trim()
    if (eq > 0 && BUILD_COMMIT_KEYS.has(key)) env[key] = line.slice(eq + 1).trim()
  }
  return env
}

/** The link to the commit on GitHub, or null when the repo is unknown. */
export function commitUrl({ sha, repoUrl }: BuildCommit): string | null {
  return sha && repoUrl ? `${repoUrl}/commit/${sha}` : null
}

export function shortSha(sha: string): string {
  return sha.slice(0, 7)
}
