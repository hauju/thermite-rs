// Regenerate auth CSS tokens with the Bun runtime already used for Tailwind.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
try {
  // Resolve the application's actual dependency: oxidt-auth is a git dependency, so ask Cargo where it checked it out.
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
  // The workspace can hold several oxidt-auth versions; take the one this package depends on.
  const self = metadata.packages.find((p) => p.manifest_path === resolve(root, 'Cargo.toml'));
  const node = metadata.resolve.nodes.find((n) => n.id === self?.id);
  const authId = node?.deps.find((d) => d.name === 'auth' || d.name === 'oxidt_auth')?.pkg;
  const manifestPath = metadata.packages.find((p) => p.id === authId)?.manifest_path;
  if (!manifestPath) throw new Error('Expected an oxidt-auth dependency in Cargo.toml');
  const auth = dirname(manifestPath);
  const version = readFileSync(resolve(auth, 'Cargo.toml'), 'utf8').match(/^version\s*=\s*"([^"]+)"/m)?.[1];
  if (!version) throw new Error('Expected an explicit oxidt-auth version');
  const tokens = new Set();
  for (const page of ['src/topcoat/login_page.rs', 'src/topcoat/local_login.js', 'src/topcoat/ferriskey_login.rs', 'src/topcoat/ferriskey_login.js']) {
    const source = readFileSync(resolve(auth, page), 'utf8');
    for (const match of source.matchAll(/"((?:[^"\\]|\\.)*)"/g)) {
      for (const token of match[1].split(/\s+/)) {
        if (/^[A-Za-z0-9_:\-./\[\]#%!]+$/.test(token) && /[A-Za-z]/.test(token) && !token.includes('://')) tokens.add(token);
      }
    }
  }
  const header = `<!--
  oxidt-auth Topcoat login page safelist (oxidt-auth v${version}).

  Shared login-page classes are listed here for the app stylesheet.
  this file is an @source in tailwind.css. Regenerate with \`just safelist\`
  whenever the oxidt-auth pin changes.
-->
`;
  writeFileSync(resolve(root, 'safelist-oxidt-auth.html'), header + '<div class="' + [...tokens].sort().join(' ') + '"></div>\n');
  console.log(`Wrote safelist-oxidt-auth.html with ${tokens.size} tokens from oxidt-auth v${version}`);
} catch (error) {
  console.error(`Safelist generation failed: ${error.message}`);
  process.exitCode = 1;
}
