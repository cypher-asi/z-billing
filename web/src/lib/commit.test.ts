import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { CommitLink } from '@/components/CommitLink'
import { githubRepoUrl, normalizeSha, parseBuildCommitFile, resolveBuildCommit, type BuildCommit, type GitRunner } from './commit'

const SHA = '0123456789abcdef0123456789abcdef01234567'
const OTHER = 'fedcba9876543210fedcba9876543210fedcba98'
const REPO = 'https://github.com/cypher-asi/zauth'

const noGit: GitRunner = () => null
function fakeGit(head: string | null, origin: string | null): GitRunner {
  return (args) => (args[0] === 'rev-parse' ? head : origin)
}
const render = (commit: BuildCommit) => renderToStaticMarkup(createElement(CommitLink, { commit }))

describe('build commit', () => {
  it('accepts only full hex shas', () => {
    expect(normalizeSha(` ${SHA.toUpperCase()}\n`)).toBe(SHA)
    expect(normalizeSha('0123456')).toBeNull()
    expect(normalizeSha('not-a-sha')).toBeNull()
    expect(normalizeSha(undefined)).toBeNull()
  })

  it('turns GitHub remotes into repo URLs', () => {
    expect(githubRepoUrl('https://github.com/cypher-asi/zauth.git')).toBe(REPO)
    expect(githubRepoUrl('https://github.com/cypher-asi/zauth')).toBe(REPO)
    expect(githubRepoUrl('git@github.com:cypher-asi/zauth.git')).toBe(REPO)
    expect(githubRepoUrl('ssh://git@github.com/cypher-asi/zauth.git')).toBe(REPO)
    expect(githubRepoUrl('https://x-access-token:abc@github.com/cypher-asi/zauth.git')).toBe(REPO)
    expect(githubRepoUrl('https://gitlab.com/cypher-asi/zauth.git')).toBeNull()
    expect(githubRepoUrl('aura-blocked-push://use-git_ship/github.com/cypher-asi/zauth.git')).toBeNull()
  })

  it('prefers the Vercel sha, then GITHUB_SHA, then local HEAD', () => {
    const git = fakeGit(OTHER, `${REPO}.git`)
    expect(resolveBuildCommit({ VERCEL_GIT_COMMIT_SHA: SHA, GITHUB_SHA: OTHER }, git).sha).toBe(SHA)
    expect(resolveBuildCommit({ GITHUB_SHA: SHA }, git).sha).toBe(SHA)
    expect(resolveBuildCommit({}, git)).toEqual({ sha: OTHER, repoUrl: REPO })
  })

  it('falls back to CI variables for the repo without a git checkout', () => {
    const vercel = { VERCEL_GIT_COMMIT_SHA: SHA, VERCEL_GIT_REPO_OWNER: 'cypher-asi', VERCEL_GIT_REPO_SLUG: 'zauth' }
    expect(resolveBuildCommit(vercel, noGit)).toEqual({ sha: SHA, repoUrl: REPO })
    expect(resolveBuildCommit({ GITHUB_SHA: SHA, GITHUB_REPOSITORY: 'cypher-asi/zauth' }, noGit)).toEqual({
      sha: SHA,
      repoUrl: REPO,
    })
    expect(resolveBuildCommit({ GITHUB_SHA: SHA }, noGit)).toEqual({ sha: SHA, repoUrl: null })
  })

  it('is a dev build when no sha is available', () => {
    expect(resolveBuildCommit({ VERCEL_GIT_COMMIT_SHA: '' }, noGit)).toEqual({ sha: null, repoUrl: null })
  })

  it('reads GITHUB_SHA and GITHUB_REPOSITORY from the build commit file', () => {
    const env = parseBuildCommitFile(`GITHUB_SHA=${SHA}\nGITHUB_REPOSITORY= cypher-asi/zauth\r\nPATH=/evil\n=x\nnoise\n`)
    expect(env).toEqual({ GITHUB_SHA: SHA, GITHUB_REPOSITORY: 'cypher-asi/zauth' })
    expect(resolveBuildCommit({ ...{ GITHUB_SHA: OTHER }, ...env }, noGit)).toEqual({ sha: SHA, repoUrl: REPO })
    expect(parseBuildCommitFile(null)).toEqual({})
  })
})

describe('CommitLink', () => {
  it('links the short sha to the commit on GitHub in a new tab', () => {
    const html = render({ sha: SHA, repoUrl: REPO })
    expect(html).toContain(`href="${REPO}/commit/${SHA}"`)
    expect(html).toContain('target="_blank"')
    expect(html).toContain('rel="noopener noreferrer"')
    expect(html).toMatch(/>0123456<\/a>$/)
  })

  it('shows the short sha without a link when the repo is unknown', () => {
    const html = render({ sha: SHA, repoUrl: null })
    expect(html).not.toContain('<a')
    expect(html).toMatch(/>0123456<\/span>$/)
  })

  it('shows "dev" without a link when there is no sha', () => {
    const html = render({ sha: null, repoUrl: null })
    expect(html).not.toContain('<a')
    expect(html).not.toContain('href')
    expect(html).toMatch(/>dev<\/span>$/)
  })
})
