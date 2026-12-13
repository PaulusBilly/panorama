// Static HTML pages in the style of site/join/index.html. No scripts, no third-party requests.

import { displayCode } from "./code";
import { FONT_FACES } from "./fonts";
import { WORDMARK_SVG } from "./wordmark";

const RELEASES_URL = "https://github.com/PaulusBilly/panorama/releases/latest";
const REPO_URL = "https://github.com/PaulusBilly/panorama";

export const PAGE_CSP =
  "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const STYLES = `${FONT_FACES}
  :root {
    --canvas: #0a0a0a;
    --ink: #fff;
    --ink-muted: oklch(1 0 0 / 0.64);
    --ink-faint: oklch(1 0 0 / 0.44);
    --glass: oklch(1 0 0 / 0.08);
    --glass-hover: oklch(1 0 0 / 0.14);
    --rule: oklch(1 0 0 / 0.12);
    --accent: #3048ff;
    --accent-hover: #4a5fff;
    --gutter: clamp(16px, 5vw, 56px);
    --ease-out: cubic-bezier(0.22, 1, 0.36, 1);
  }
  * { box-sizing: border-box; }
  html { background: var(--canvas); }
  body {
    margin: 0;
    min-height: 100vh;
    min-height: 100dvh;
    display: grid;
    grid-template-rows: auto 1fr auto;
    background: var(--canvas);
    color: var(--ink);
    font: 400 1rem/1.55 "Aspekta", system-ui, -apple-system, "Segoe UI", sans-serif;
    -webkit-font-smoothing: antialiased;
    padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
  }
  ::selection { background: var(--accent); color: var(--ink); }
  header, main, footer { padding-inline: var(--gutter); }
  header { padding-top: 28px; }
  .wordmark { display: block; width: 112px; height: auto; color: var(--ink); }
  main {
    align-self: center;
    width: 100%;
    max-width: calc(40rem + 2 * var(--gutter));
    padding-block: 48px;
  }
  h1 {
    margin: 0;
    max-width: 14ch;
    font-size: clamp(2.25rem, 7vw, 4rem);
    line-height: 0.98;
    font-weight: 700;
    letter-spacing: -0.025em;
    text-transform: uppercase;
    text-wrap: balance;
  }
  .lead { margin: 20px 0 0; max-width: 36ch; font-size: 1.0625rem; color: var(--ink-muted); text-wrap: pretty; }
  .room { margin-top: 36px; }
  .room-label { margin: 0; color: var(--ink-faint); font-size: 0.875rem; }
  .code {
    margin: 6px 0 0;
    font-size: clamp(2rem, 10vw, 4.5rem);
    line-height: 1;
    font-weight: 500;
    font-variant-numeric: tabular-nums slashed-zero;
    letter-spacing: 0.04em;
    white-space: nowrap;
    -webkit-user-select: all;
    user-select: all;
  }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin-top: 36px; }
  .button {
    appearance: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 10px;
    min-height: 52px;
    padding: 0 28px;
    border: 0;
    border-radius: 999px;
    background: var(--glass);
    color: var(--ink);
    font-family: inherit;
    font-size: 1rem;
    font-weight: 500;
    line-height: 1;
    text-decoration: none;
    cursor: pointer;
    transition: background-color 160ms var(--ease-out), transform 160ms var(--ease-out);
    -webkit-tap-highlight-color: transparent;
  }
  .button svg { width: 18px; height: 18px; flex: none; }
  .button:hover { background: var(--glass-hover); }
  .button:active { transform: scale(0.97); }
  .button.primary { background: var(--accent); }
  .button.primary:hover { background: var(--accent-hover); }
  .button:focus-visible { outline: 2px solid var(--ink); outline-offset: 3px; }
  .hint { margin: 28px 0 0; padding-top: 20px; border-top: 1px solid var(--rule); max-width: 36rem; color: var(--ink-faint); font-size: 0.9375rem; }
  footer { padding-bottom: 28px; color: var(--ink-faint); font-size: 0.875rem; }
  footer a { color: var(--ink-muted); text-underline-offset: 3px; text-decoration-color: var(--ink-faint); }
  footer a:hover { color: var(--ink); }
  @media (max-width: 520px) {
    .actions { flex-direction: column; align-items: stretch; }
  }
  @media (prefers-reduced-motion: reduce) {
    .button { transition: none; }
    .button:active { transform: none; }
  }
`;

const DOWNLOAD_BUTTON = `<a class="button" href="${RELEASES_URL}" rel="noopener">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2M7 11l5 5 5-5M12 4v12"/></svg>
      Download Panorama
    </a>`;

function layout(title: string, main: string): string {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="referrer" content="no-referrer">
<meta name="robots" content="noindex">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="#0a0a0a">
<title>${title}</title>
<style>${STYLES}</style>
</head>
<body>
<header>
  <a href="${REPO_URL}" rel="noopener" aria-label="Panorama">${WORDMARK_SVG}</a>
</header>
<main>
${main}
</main>
<footer>
  Panorama is a free, open-source Stremio player for Mac and Windows. <a href="${REPO_URL}" rel="noopener">Source on GitHub</a>
</footer>
</body>
</html>
`;
}

/** `code` must already be canonical (alphabet characters only), so it needs no escaping. */
export function invitePage(code: string): string {
  return layout(
    "Join a Panorama watch party",
    `  <h1>Join the watch party</h1>
  <p class="lead">You’re invited to watch together. Open Panorama to join, and your host will let you in.</p>
  <div class="room">
    <p class="room-label">Room code</p>
    <p class="code">${displayCode(code)}</p>
  </div>
  <div class="actions">
    <a class="button primary" href="panorama://join/${code}">Open Panorama</a>
    ${DOWNLOAD_BUTTON}
  </div>
  <p class="hint">Or open Panorama, choose Join party and type the code. Room codes need Panorama 0.3 or newer.</p>`,
  );
}

export function homePage(): string {
  return layout(
    "Panorama party invites",
    `  <h1>Panorama party invites</h1>
  <p class="lead">This address hosts invite links for Panorama watch parties. If someone sent you one, open the whole link to see the room code.</p>
  <div class="actions">
    ${DOWNLOAD_BUTTON}
  </div>`,
  );
}

export function notFoundPage(): string {
  return layout(
    "Invite not found",
    `  <h1>Invite not found</h1>
  <p class="lead">This invite link isn’t valid. Check the code with whoever invited you.</p>
  <div class="actions">
    ${DOWNLOAD_BUTTON}
  </div>`,
  );
}
