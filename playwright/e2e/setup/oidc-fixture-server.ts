import * as crypto from 'node:crypto';
import * as http from 'node:http';

/**
 * A local mock Google OAuth 2.0 / OIDC server for Playwright E2E tests (#107).
 *
 * Serves:
 * - `GET  /.well-known/jwks.json` — RSA public key JWK set (`kid: mock-google-k1`, `RS256`)
 * - `GET  /o/oauth2/v2/auth`      — validates `code_challenge_method=S256` + `state` + `nonce`,
 *                                   issues a single-use code (or `error`) and redirects back
 * - `POST /token`                 — validates `redirect_uri` & `S256(code_verifier)`, returns RS256 `id_token`
 * - `POST /__control/persona`     — sets the persona returned on the next authorize/token flow
 */
export const OIDC_FIXTURE_PORT = Number(process.env.OIDC_FIXTURE_PORT || 18085);
export const OIDC_FIXTURE_BASE = `http://127.0.0.1:${OIDC_FIXTURE_PORT}`;
export const MOCK_GOOGLE_CLIENT_ID =
  process.env.GOOGLE_CLIENT_ID || 'mock-google-client-id.apps.googleusercontent.com';
export const MOCK_GOOGLE_CLIENT_SECRET =
  process.env.GOOGLE_CLIENT_SECRET || 'mock-google-client-secret';

export interface MockOidcPersona {
  sub: string;
  email: string;
  email_verified: boolean;
  given_name?: string;
  family_name?: string;
  error?: string;
}

interface PendingCode {
  clientId: string;
  redirectUri: string;
  codeChallenge: string;
  nonce: string;
  persona: MockOidcPersona;
}

function base64UrlEncode(input: Buffer | string): string {
  const buf = typeof input === 'string' ? Buffer.from(input, 'utf8') : input;
  return buf.toString('base64url');
}

function readBody(req: http.IncomingMessage): Promise<string> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    req.on('data', (c: Buffer) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

/**
 * Configures the active persona served by the running OIDC fixture server.
 */
export async function setMockOidcPersona(persona: MockOidcPersona): Promise<void> {
  const res = await fetch(`${OIDC_FIXTURE_BASE}/__control/persona`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(persona),
  });
  if (!res.ok) {
    throw new Error(`Failed to set mock OIDC persona: ${res.status} ${await res.text()}`);
  }
}

/** Starts the local mock OIDC server; resolves to an async stop callback. */
export async function startOidcFixtureServer(): Promise<() => Promise<void>> {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', { modulusLength: 2048 });
  const exported = publicKey.export({ format: 'jwk' });
  const publicJwk = {
    ...exported,
    kid: 'mock-google-k1',
    alg: 'RS256',
    use: 'sig',
  };

  let activePersona: MockOidcPersona = {
    sub: 'mock-google-sub-default',
    email: 'e2e.oidc.default@example.com',
    email_verified: true,
    given_name: 'Default',
    family_name: 'User',
  };
  const pendingCodes = new Map<string, PendingCode>();

  function handleAuthorize(reqUrl: URL, res: http.ServerResponse): void {
    const clientId = reqUrl.searchParams.get('client_id') || '';
    const redirectUri = reqUrl.searchParams.get('redirect_uri') || '';
    const state = reqUrl.searchParams.get('state') || '';
    const nonce = reqUrl.searchParams.get('nonce') || '';
    const codeChallenge = reqUrl.searchParams.get('code_challenge') || '';
    const challengeMethod = reqUrl.searchParams.get('code_challenge_method') || '';

    if (
      !clientId ||
      !redirectUri ||
      !state ||
      !nonce ||
      !codeChallenge ||
      challengeMethod !== 'S256'
    ) {
      res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('Missing or invalid OIDC PKCE authorize parameters');
      return;
    }

    const target = new URL(redirectUri);
    if (activePersona.error) {
      target.searchParams.set('error', activePersona.error);
      target.searchParams.set('state', state);
      res.writeHead(302, { location: target.toString() }).end();
      return;
    }

    const code = crypto.randomBytes(24).toString('base64url');
    pendingCodes.set(code, {
      clientId,
      redirectUri,
      codeChallenge,
      nonce,
      persona: { ...activePersona },
    });
    target.searchParams.set('code', code);
    target.searchParams.set('state', state);
    res.writeHead(302, { location: target.toString() }).end();
  }

  function buildSignedIdToken(record: PendingCode): string {
    const now = Math.floor(Date.now() / 1000);
    const headerB64 = base64UrlEncode(JSON.stringify({ alg: 'RS256', typ: 'JWT', kid: 'mock-google-k1' }));
    const payload: Record<string, unknown> = {
      iss: 'https://accounts.google.com',
      aud: record.clientId,
      azp: record.clientId,
      sub: record.persona.sub,
      email: record.persona.email,
      email_verified: record.persona.email_verified,
      nonce: record.nonce,
      iat: now,
      exp: now + 300,
    };
    if (record.persona.given_name !== undefined) {
      payload.given_name = record.persona.given_name;
    }
    if (record.persona.family_name !== undefined) {
      payload.family_name = record.persona.family_name;
    }
    const payloadB64 = base64UrlEncode(JSON.stringify(payload));
    const signingInput = `${headerB64}.${payloadB64}`;
    const signature = crypto
      .createSign('RSA-SHA256')
      .update(signingInput)
      .end()
      .sign(privateKey)
      .toString('base64url');
    return `${signingInput}.${signature}`;
  }

  async function handleToken(req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
    const params = new URLSearchParams(await readBody(req));
    const code = params.get('code') || '';
    const codeVerifier = params.get('code_verifier') || '';
    const redirectUri = params.get('redirect_uri') || '';
    const grantType = params.get('grant_type') || '';

    const record = pendingCodes.get(code);
    pendingCodes.delete(code);

    if (!record || grantType !== 'authorization_code' || record.redirectUri !== redirectUri) {
      res.writeHead(400, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: 'invalid_grant' }));
      return;
    }

    const expectedChallenge = crypto.createHash('sha256').update(codeVerifier).digest('base64url');
    if (expectedChallenge !== record.codeChallenge) {
      res.writeHead(400, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: 'invalid_grant', error_description: 'PKCE mismatch' }));
      return;
    }

    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(
      JSON.stringify({
        access_token: 'mock-google-access-token',
        token_type: 'Bearer',
        expires_in: 3600,
        id_token: buildSignedIdToken(record),
      }),
    );
  }

  const server = http.createServer(async (req, res) => {
    const reqUrl = new URL(req.url || '/', OIDC_FIXTURE_BASE);
    const pathname = reqUrl.pathname;

    if (req.method === 'GET' && pathname === '/.well-known/jwks.json') {
      res.writeHead(200, {
        'content-type': 'application/json',
        'cache-control': 'public, max-age=300',
      });
      res.end(JSON.stringify({ keys: [publicJwk] }));
      return;
    }

    if (req.method === 'POST' && pathname === '/__control/persona') {
      try {
        const raw = await readBody(req);
        activePersona = JSON.parse(raw) as MockOidcPersona;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true }));
      } catch (err) {
        res.writeHead(400, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ error: String(err) }));
      }
      return;
    }

    if (req.method === 'GET' && pathname === '/o/oauth2/v2/auth') {
      handleAuthorize(reqUrl, res);
      return;
    }

    if (req.method === 'POST' && pathname === '/token') {
      await handleToken(req, res);
      return;
    }

    res.writeHead(404).end();
  });

  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(OIDC_FIXTURE_PORT, '127.0.0.1', () => resolve());
  });
  console.log(`✓ Mock OIDC fixture server on ${OIDC_FIXTURE_BASE}`);
  return () => new Promise<void>((resolve) => server.close(() => resolve()));
}
