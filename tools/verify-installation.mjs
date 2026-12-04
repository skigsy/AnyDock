import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { promisify } from 'node:util'

const baselineVersion = '0.2.2'
const baselineManifestSha = '0f57a2bcff9cba0d9a4494f0a01e39c51075748d833ee0ad7284992eb27e6069'
const baselineUrl = 'https://github.com/skigsy/AnyDock/releases/download/v' + baselineVersion + '/'
const platform = {
  'win32-x64': 'windows-x64',
  'linux-x64': 'linux-x64',
  'darwin-arm64': 'macos-arm64',
}[`${process.platform}-${process.arch}`]
const exeName = process.platform === 'win32' ? 'anydock.exe' : 'anydock'
const archiveName = version => `AnyDock-${version}-${platform}${process.platform === 'win32' ? '.zip' : '.tar.gz'}`
const digest = bytes => createHash('sha256').update(bytes).digest('hex')
const fileDigest = async path => digest(await readFile(path))
const exec = promisify(execFile)
const stage = '01-work'

async function command(executable, args, cwd, env = process.env) {
  try {
    const { stdout } = await exec(executable, args, { cwd, env, windowsHide: true, timeout: 60_000 })
    return stdout.trim()
  } catch (error) {
    throw Error(`${basename(executable)} ${args.join(' ')}: ${error.stderr?.trim() || error.message}`, { cause: error })
  }
}

async function download(name) {
  const response = await fetch(baselineUrl + name, { signal: AbortSignal.timeout(120_000) })
  assert(response.ok, `Download failed for ${name}: HTTP ${response.status}`)
  return Buffer.from(await response.arrayBuffer())
}

async function extract(archive, destination, manifest) {
  await mkdir(destination)
  if (archive.endsWith('.zip')) {
    await command('python', ['-m', 'zipfile', '-e', archive, destination], destination)
  } else {
    await command('tar', ['-xf', archive, '-C', destination], destination)
  }
  assert.deepEqual(await readdir(destination), [manifest.root], 'Unexpected archive root')
  const release = join(destination, manifest.root)
  assert.equal(await fileDigest(join(release, 'bin', exeName)), manifest.executableSha, 'Executable digest mismatch')
  return release
}

async function snapshot(root) {
  const entries = await readdir(root, { withFileTypes: true })
  const result = {}
  for (const entry of entries) {
    const path = join(root, entry.name)
    if (entry.isDirectory()) {
      result[entry.name] = await snapshot(path)
    } else {
      assert(entry.isFile(), `Unexpected workspace member ${path}`)
      result[entry.name] = await fileDigest(path)
    }
  }
  return result
}

function executableHash(files) {
  const matches = files.filter(file => file.path === `bin/${exeName}`)
  assert.equal(matches.length, 1, 'Expected one executable member')
  assert.match(matches[0].sha256, /^[a-f0-9]{64}$/)
  return matches[0].sha256
}

const [packageDirectory, expectedCommit, controllerPath, ...extra] = process.argv.slice(2)
assert(packageDirectory && platform && !extra.length,
  'Usage: node tools/verify-installation.mjs PACKAGE_DIRECTORY [COMMIT] [DEBUG_CONTROLLER]')
const candidateDirectory = resolve(packageDirectory)
const candidate = JSON.parse(await readFile(join(candidateDirectory, 'MANIFEST.json'), 'utf8'))
assert.equal(candidate.platform, platform)
assert.match(candidate.version, /^\d+\.\d+\.\d+$/)
assert.notEqual(candidate.version, baselineVersion)
assert.equal(candidate.root, `AnyDock-${candidate.version}`)
if (expectedCommit) assert.equal(candidate.commit, expectedCommit, 'Package is not from the expected commit')
candidate.executableSha = executableHash(candidate.files)
const candidateName = archiveName(candidate.version)
const candidateArchive = join(candidateDirectory, candidateName)
assert.equal(await fileDigest(candidateArchive), candidate.archives.find(file => file.name === candidateName)?.sha256,
  'Candidate archive digest mismatch')

const tempParent = await realpath(tmpdir())
const scratchPrefix = 'anydock-installation-check-'
const scratch = await mkdtemp(join(tempParent, scratchPrefix))
try {
  const baselineBytes = await download('MANIFEST.json')
  assert.equal(digest(baselineBytes), baselineManifestSha, 'Published baseline manifest digest mismatch')
  const baselineManifest = JSON.parse(baselineBytes)
  assert.equal(baselineManifest.version, baselineVersion)
  assert.equal(baselineManifest.root, `AnyDock-${baselineVersion}`)
  const baselinePackage = baselineManifest.packages.find(row => row.platform === platform)
  const baselineName = archiveName(baselineVersion)
  assert.equal(baselinePackage?.name, baselineName)
  const baselineArchiveBytes = await download(baselineName)
  assert.equal(digest(baselineArchiveBytes), baselinePackage.sha256, 'Published baseline archive digest mismatch')
  const baselineManifestPath = join(scratch, 'baseline-manifest.json')
  const baselineArchive = join(scratch, baselineName)
  await writeFile(baselineManifestPath, baselineBytes)
  await writeFile(baselineArchive, baselineArchiveBytes)

  const old = {
    version: baselineVersion,
    root: baselineManifest.root,
    executableSha: executableHash(baselinePackage.files),
  }
  const oldRelease = await extract(baselineArchive, join(scratch, 'Old release'), old)
  const newRelease = await extract(candidateArchive, join(scratch, 'New release'), candidate)
  const oldExe = join(oldRelease, 'bin', exeName)
  const newExe = join(newRelease, 'bin', exeName)
  const controller = controllerPath ? await realpath(controllerPath) : newExe
  const workspace = join(scratch, 'Existing project')
  const installRoot = join(scratch, 'Installed AnyDock')
  const launcher = join(installRoot, exeName)
  await mkdir(workspace)
  await writeFile(join(workspace, 'AGENTS.md'), '# Existing project instructions\n')
  await writeFile(join(workspace, 'notes.md'), 'Owner notes\n')
  const invoke = (executable, ...args) => command(executable, args, workspace)
  assert.equal(await invoke(oldExe, '--version'), `anydock ${old.version}`)
  assert.equal(await invoke(newExe, '--version'), `anydock ${candidate.version}`)
  assert.equal(await invoke(controller, '--version'), `anydock ${candidate.version}`)
  await invoke(oldExe, 'init')

  async function makeReview(executable, run) {
    const decision = `Approve the ${run} handoff?`
    await invoke(executable, 'run', run, '--brief', 'Authorized verification work',
      '--work', 'Write a handoff', '--output', 'handoff.md', '--review', decision)
    const output = join(workspace, 'runs', run, 'stages', stage, 'outputs', 'handoff.md')
    await writeFile(output, `# ${run} result\n`)
    await invoke(executable, 'complete', run, stage, '--attempt', '1')
    const review = await invoke(executable, 'review', run)
    const revision = review.match(/^\s*Revision: ([a-f0-9]{64})\s*$/m)?.[1]
    assert(revision, `Missing revision in ${run} review`)
    assert(review.includes(decision), `Missing decision in ${run} review`)
    return { run, revision, decision }
  }

  const approved = await makeReview(oldExe, 'approved')
  await invoke(oldExe, 'approve', approved.run, stage, '--revision', approved.revision)
  const approvedState = JSON.parse(await readFile(join(workspace, 'runs', approved.run, '.anydock', 'state.json'), 'utf8'))
  const approvedStage = approvedState.stages[stage]
  assert.match(approvedStage.head, /^[a-f0-9]{64}$/)
  assert.deepEqual(approvedStage.approvals, [approvedStage.head])
  const pending = await makeReview(oldExe, 'pending')
  const original = await snapshot(workspace)
  const child = join(workspace, 'runs', pending.run)
  await assert.rejects(invoke(newExe, '-C', child, 'check', '--exact-root'), /Pass the exact workspace root/)
  await assert.rejects(invoke(newExe, 'installation', '--root', installRoot, 'switch',
    '--source', oldExe, '--manifest', baselineManifestPath, '--workspace', child), /Pass the exact workspace root/)
  await invoke(controller, 'installation', '--root', installRoot, 'switch',
    '--source', oldExe, '--manifest', baselineManifestPath, '--workspace', workspace)
  const initialLauncherSha = await fileDigest(launcher)
  assert.equal(initialLauncherSha, await fileDigest(controller), 'Initial launcher is not the specified controller')
  let launcherSha = initialLauncherSha

  async function verifySelection(release, expectedWorkspace, reviews) {
    const version = await invoke(launcher, '--version')
    assert.equal(version, `anydock ${release.version}`)
    const installation = await invoke(launcher, 'installation', 'status')
    assert(installation.includes(`Active AnyDock ${release.version} (${release.executableSha})`))
    assert.match(installation, /1 workspace roots? registered for checks\./)
    const history = await invoke(launcher, 'history', approved.run, stage)
    assert(history.split(/\r?\n/).some(line => {
      const [revision, ...labels] = line.split(' | ')
      return revision === approvedStage.head && labels.includes('approved')
    }), 'Approved revision changed')
    for (const { run, revision, decision } of reviews) {
      const review = await invoke(launcher, 'review', run)
      assert(review.includes(`Revision: ${revision}`), `${run} pending revision changed`)
      assert(review.includes(decision), `${run} pending decision changed`)
      await assert.rejects(invoke(launcher, 'next', run), /awaits human review/)
    }
    assert.deepEqual(await snapshot(workspace), expectedWorkspace, 'Workspace bytes changed during installation checks')
    assert.equal(await fileDigest(launcher), launcherSha, 'Stable launcher bytes changed')
  }

  await verifySelection(old, original, [pending])
  await assert.rejects(invoke(launcher, 'installation', 'switch', '--source', newExe,
    '--sha256', '0'.repeat(64)), /executable SHA-256 mismatch/)
  await verifySelection(old, original, [pending])
  const refreshArgs = ['installation', '--root', installRoot, 'switch', '--source', newExe,
    '--sha256', candidate.executableSha, '--refresh-launcher']
  if (controllerPath) {
    assert.notEqual(initialLauncherSha, candidate.executableSha, 'The debug controller must have distinct bytes')
    await invoke(newExe, ...refreshArgs)
    launcherSha = await fileDigest(launcher)
    assert.equal(launcherSha, candidate.executableSha, 'Packaged executable did not replace the launcher')
  } else {
    await invoke(launcher, 'installation', 'switch', '--source', newExe, '--sha256', candidate.executableSha)
  }
  await verifySelection(candidate, original, [pending])

  if (controllerPath) {
    const selection = join(installRoot, 'anydock-installation', 'selection.json')
    const selectionSha = await fileDigest(selection)
    await assert.rejects(command(controller, ['installation', '--root', installRoot, 'switch',
      '--source', controller, '--sha256', initialLauncherSha, '--refresh-launcher'], workspace,
    { ...process.env, ANYDOCK_TEST_STOP: 'before-launcher-refresh' }), error => error.cause?.code === 71)
    assert.equal(await fileDigest(selection), selectionSha, 'Interrupted launcher refresh changed selection')
    await verifySelection(candidate, original, [pending])
    await invoke(newExe, ...refreshArgs)
    await verifySelection(candidate, original, [pending])
  }

  const writtenByCandidate = await makeReview(launcher, 'after-switch')
  const updated = await snapshot(workspace)
  const { 'after-switch': addedRun, ...oldRuns } = updated.runs
  assert(addedRun, 'Expected a run written by the candidate')
  assert.deepEqual({ ...updated, runs: oldRuns }, original, 'Writing a new run changed existing project files')

  await invoke(launcher, 'installation', 'rollback')
  await verifySelection(old, updated, [pending, writtenByCandidate])
  await invoke(launcher, 'installation', 'switch', '--source', newExe, '--sha256', candidate.executableSha)
  await verifySelection(candidate, updated, [pending, writtenByCandidate])

  console.log(JSON.stringify({
    platform,
    commit: candidate.commit,
    versions: [old.version, candidate.version, old.version, candidate.version],
    baselineManifestSha,
    baselineArchiveSha: baselinePackage.sha256,
    candidateArchiveSha: await fileDigest(candidateArchive),
    initialLauncherSha,
    launcherSha,
    verifiedLauncherRefresh: Boolean(controllerPath),
    verified: ['exact workspace root', 'rejected incorrect digest', 'source and run bytes preserved',
      'approved and pending revisions preserved', 'baseline reads candidate writes', 'rollback and roll-forward'],
  }, null, 2))
} finally {
  const checked = await realpath(scratch)
  assert(checked === scratch && dirname(checked) === tempParent && basename(checked).startsWith(scratchPrefix),
    `Unexpected installation verification folder ${checked}`)
  await rm(checked, { recursive: true, force: true })
}
