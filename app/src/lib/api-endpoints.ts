import {
  getEndpointVersion,
  isDotCom,
  isGHE,
  isGHES,
  updateEndpointVersion,
} from './endpoint-capabilities'
import {
  clearCertificateErrorSuppressionFor,
  suppressCertificateErrorFor,
} from './suppress-certificate-error'
import { getUserAgent } from './http'
import {
  clientID,
  dotComHTMLURLOverride,
  getDotComAPIEndpoint,
  hasDotComAPIEndpointOverride,
} from './api-endpoint-config'

/**
 * The OAuth scopes we want to request. `read:org` is required to see
 * repositories owned by organizations whose membership is private:
 * without it, `/user/orgs` lists only public memberships and
 * `/user/repos?affiliation=organization_member` returns nothing for
 * those organizations, even though the same token can open their
 * public repositories directly.
 */
const oauthScopes = ['repo', 'user', 'workflow', 'read:org']

/**
 * Map a repository's URL to the endpoint associated with it. For example:
 *
 * https://github.com/desktop/desktop -> https://api.github.com
 * http://github.mycompany.com/my-team/my-project -> http://github.mycompany.com/api
 */
export function getEndpointForRepository(url: string): string {
  const parsed = new URL(url)
  if (parsed.hostname === 'github.com') {
    return getDotComAPIEndpoint()
  } else {
    return `${parsed.protocol}//${parsed.hostname}/api`
  }
}

/**
 * Get the URL for the HTML site. For example:
 *
 * https://api.github.com -> https://github.com
 * http://github.mycompany.com/api -> http://github.mycompany.com
 * https://github.mycompany.com:8443/api/v3 -> https://github.mycompany.com:8443
 */
export function getHTMLURL(endpoint: string): string {
  if (dotComHTMLURLOverride !== undefined) {
    return dotComHTMLURLOverride
  }

  // In the case of GitHub.com, the HTML site lives on the parent domain.
  //  E.g., https://api.github.com -> https://github.com
  //
  // Whereas with Enterprise, it lives on the same domain but without the
  // API path:
  //  E.g., https://github.mycompany.com/api/v3 -> https://github.mycompany.com
  //
  // We need to normalize them.
  if (endpoint === getDotComAPIEndpoint() && !hasDotComAPIEndpointOverride()) {
    return 'https://github.com'
  } else {
    if (isGHE(endpoint)) {
      const url = new URL(endpoint)

      url.pathname = '/'

      if (url.hostname.startsWith('api.')) {
        url.hostname = url.hostname.replace(/^api\./, '')
      }

      return url.toString()
    }

    // Use the origin rather than the hostname so that GitHub Enterprise
    // Server instances running on a non-default port retain their port.
    return new URL(endpoint).origin
  }
}

/**
 * Get the API URL for an HTML URL. For example:
 *
 * http://github.mycompany.com -> https://github.mycompany.com/api/v3
 */
export function getEnterpriseAPIURL(endpoint: string): string {
  const { host } = new window.URL(endpoint)

  return isGHE(endpoint) ? `https://api.${host}/` : `https://${host}/api/v3`
}

export const getAPIEndpoint = (endpoint: string) =>
  isDotCom(endpoint) ? getDotComAPIEndpoint() : getEnterpriseAPIURL(endpoint)

/**
 * Build an OAuth authorization URL.
 *
 * Supplying a login requests that account and disables sign-up. The caller
 * must still verify the identity returned by OAuth.
 */
export function getOAuthAuthorizationURL(
  endpoint: string,
  state: string,
  login: string | undefined,
  shortLived: boolean
): string {
  const urlBase = getHTMLURL(endpoint)
  const scope = encodeURIComponent(
    (shortLived && !isGHES(endpoint)
      ? [...oauthScopes, 'offline_access']
      : oauthScopes
    ).join(' ')
  )
  // Without a specific login, let the user pick which of their browser's
  // GitHub sessions to sign in with rather than silently using the active one.
  const accountParameters =
    login === undefined
      ? '&prompt=select_account'
      : `&login=${encodeURIComponent(login)}&allow_signup=false`

  return new window.URL(
    `/login/oauth/authorize?client_id=${clientID}&scope=${scope}&state=${state}${accountParameters}`,
    urlBase
  ).toString()
}

export function tryUpdateEndpointVersionFromResponse(
  endpoint: string,
  response: Response
) {
  const gheVersion = response.headers.get('x-github-enterprise-version')
  if (gheVersion !== null) {
    updateEndpointVersion(endpoint, gheVersion)
  }
}

const knownThirdPartyHosts = new Set([
  'dev.azure.com',
  'gitlab.com',
  'bitbucket.org',
  'amazonaws.com',
  'visualstudio.com',
])

const isKnownThirdPartyHost = (hostname: string) => {
  if (knownThirdPartyHosts.has(hostname)) {
    return true
  }

  for (const knownHost of knownThirdPartyHosts) {
    if (hostname.endsWith(`.${knownHost}`)) {
      return true
    }
  }

  return false
}

/**
 * Attempts to determine whether or not the url belongs to a GitHub host.
 *
 * This is a best-effort attempt and may return `undefined` if encountering
 * an error making the discovery request
 */
export async function isGitHubHost(url: string) {
  const { hostname } = new window.URL(url)

  const endpoint =
    hostname === 'github.com' || hostname === 'api.github.com'
      ? getDotComAPIEndpoint()
      : getEnterpriseAPIURL(url)

  if (isDotCom(endpoint) || isGHE(endpoint)) {
    return true
  }

  if (isKnownThirdPartyHost(hostname)) {
    return false
  }

  // github.example.com,
  if (/(^|\.)(github)\./.test(hostname)) {
    return true
  }

  // bitbucket.example.com, etc
  if (/(^|\.)(bitbucket|gitlab)\./.test(hostname)) {
    return false
  }

  if (getEndpointVersion(endpoint) !== null) {
    return true
  }

  // Add a unique identifier to the URL to make sure our certificate error
  // supression only catches this request
  const metaUrl = `${endpoint}/meta?ghd=${crypto.randomUUID()}`

  const ac = new AbortController()
  const timeoutId = setTimeout(() => ac.abort(), 2000)
  suppressCertificateErrorFor(metaUrl)
  try {
    const response = await fetch(metaUrl, {
      headers: { 'user-agent': getUserAgent() },
      signal: ac.signal,
      credentials: 'omit',
      method: 'HEAD',
      redirect: 'error',
    })

    tryUpdateEndpointVersionFromResponse(endpoint, response)

    return response.headers.has('x-github-request-id')
  } catch (e) {
    log.debug(`isGitHubHost: failed with endpoint ${endpoint}`, e)
    return undefined
  } finally {
    clearTimeout(timeoutId)
    clearCertificateErrorSuppressionFor(metaUrl)
  }
}
