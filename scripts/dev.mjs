import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createServer } from 'vite';

const tauriCli = createRequire(import.meta.url).resolve('@tauri-apps/cli/tauri.js');
const config = JSON.parse(await readFile(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
const devUrl = config.build.devUrl;
const vite = await createServer();

try {
  await vite.listen();
  vite.printUrls();

  const response = await fetch(devUrl, { signal: AbortSignal.timeout(5000) });
  await response.text();
  if (!response.ok) throw new Error(`Vite a renvoyé HTTP ${response.status} sur ${devUrl}.`);

  // Vite tourne déjà dans ce processus. Tauri conserve sa vérification du serveur.
  const override = JSON.stringify({ build: { beforeDevCommand: null } });
  const tauri = spawn(process.execPath, [tauriCli, 'dev', '--config', override], { stdio: 'inherit' });
  let interrupted = false;
  const stop = () => {
    interrupted = true;
    if (tauri.pid && tauri.exitCode === null && tauri.signalCode === null) {
      spawnSync('taskkill.exe', ['/PID', String(tauri.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    }
  };

  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    const [code] = await once(tauri, 'exit');
    process.exitCode = interrupted ? 130 : (code ?? 1);
  } finally {
    process.off('SIGINT', stop);
    process.off('SIGTERM', stop);
  }
} finally {
  await vite.close();
}
