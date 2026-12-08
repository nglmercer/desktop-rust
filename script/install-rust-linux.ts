import { directoryOf } from './esm-utils'
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  renameSync,
  writeFileSync,
} from 'node:fs'
import { homedir } from 'node:os'
import * as path from 'node:path'
import { packageRust, stagedRustDesktop } from './package-rust'

function desktopString(value: string): string {
  if (/[\p{Cc}]/u.test(value))
    throw new Error('Paths must not contain control characters')
  return value.replaceAll('\\', '\\\\')
}

function main(): void {
  if (process.platform !== 'linux')
    throw new Error('This installer requires Linux')
  const args = process.argv.slice(2)
  const staged = args.length === 1 && args[0] === '--staged'
  if (args.length && !staged)
    throw new Error('Usage: pnpm install:linux [--staged]')
  const data = process.env.XDG_DATA_HOME || path.join(homedir(), '.local/share')
  if (!path.isAbsolute(data)) throw new Error('XDG_DATA_HOME must be absolute')
  const applications = path.join(data, 'applications')
  const launcher = path.join(applications, 'github-desktop-rs-launcher.desktop')
  const repo = path.resolve(directoryOf(import.meta.url), '..')
  process.env.DESKTOP_RUST_DIST_DIR = path.join(
    data,
    'github-desktop-rs-install'
  )
  process.env.NODE_ENV = 'production'
  process.env.RELEASE_CHANNEL = 'production'
  process.env.DESKTOP_RUST_PACKAGE_PROFILE = 'release'
  if (!staged) packageRust(repo, 'linux')
  const executable = stagedRustDesktop(repo, {
    channel: 'production',
    profile: 'release',
  })
  // Exec is parsed both as a desktop string and as a command line.
  const exec = desktopString(
    executable.replace(/["`$\\]/g, '\\$&').replaceAll('%', '%%')
  )
  const entryForIcon = (iconFile: string) => {
    const icon = path.resolve(path.dirname(executable), iconFile)
    return [
      '[Desktop Entry]',
      'Type=Application',
      'Name=GitHub Desktop (Rust)',
      `Exec="${exec}"`,
      ...(existsSync(icon) ? [`Icon=${desktopString(icon)}`] : []),
      'Terminal=false',
      'Categories=Development;RevisionControl;',
      '',
    ].join('\n')
  }
  const entry = entryForIcon('../ui/static/icon-logo.png')
  const legacyEntry = entryForIcon('../ui/static/logo-64x64@2x.png')
  mkdirSync(applications, { recursive: true })
  try {
    writeFileSync(launcher, entry, { flag: 'wx' })
  } catch (error) {
    if (!(error instanceof Error && 'code' in error && error.code === 'EEXIST'))
      throw error

    const current = lstatSync(launcher).isFile()
      ? readFileSync(launcher, 'utf8')
      : null
    if (current === entry) {
      // Already installed.
    } else if (current === legacyEntry) {
      // Replace only the exact launcher written by the previous version of
      // this installer. Rename avoids following a link at the destination.
      const temporary = `${launcher}.tmp-${process.pid}`
      writeFileSync(temporary, entry, { flag: 'wx' })
      renameSync(temporary, launcher)
    } else {
      throw new Error(`Refusing to replace existing launcher: ${launcher}`)
    }
  }
  console.log(`Installed GitHub Desktop (Rust): ${executable}`)
}

try {
  main()
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error))
  process.exitCode = 1
}
