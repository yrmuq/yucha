import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const repo = 'yrmuq/yucha';
const assetName = 'Yucha-x86_64.AppImage';
const settings = '{"appearance":{"language":"ru"}}\n';
if (process.env.GITHUB_ACTIONS !== 'true') throw new Error('Use an isolated Actions runner');
const directory = mkdtempSync(join(tmpdir(), 'yucha-gear-lever-'));
const configHome = join(directory, 'configuration');
const config = join(configHome, 'yucha');
const configFile = join(config, 'config.json');

function run(program, ...args) {
    return execFileSync(program, args, { encoding: 'utf8' }).trim();
}

function gear(...args) {
    return run('flatpak', 'run', `--filesystem=${directory}`, 'it.mijorus.gearlever', ...args);
}

const listing = run('gh', 'api', '--paginate', `repos/${repo}/releases?per_page=100`,
    '--jq', '.[] | {tag_name,draft,prerelease,assets}');
const releases = listing.split('\n').map(line => JSON.parse(line));
const latest = process.env.RELEASE_TAG;
if (latest !== run('gh', 'api', `repos/${repo}/releases/latest`, '--jq', '.tag_name')) {
    throw new Error('The requested version is not GitHub Latest');
}
const download = new Map();

function assetFor(tag) {
    const asset = releases.find(release => release.tag_name === tag)?.assets
        .find(item => item.name === assetName);
    if (!asset?.digest) throw new Error(`The AppImage for ${tag} has no GitHub checksum`);
    return asset;
}

function acquire(tag) {
    if (download.has(tag)) return download.get(tag);
    const asset = assetFor(tag);
    const expected = `https://github.com/${repo}/releases/download/${tag}/${assetName}`;
    if (asset.browser_download_url !== expected) throw new Error('Unexpected published asset URL');
    const folder = join(directory, tag);
    mkdirSync(folder, { recursive: true });
    const path = join(folder, assetName);
    run('curl', '-fLSs', '--retry', '3', expected, '-o', path);
    if (digest(path) !== asset.digest) throw new Error(`Checksum mismatch for ${tag}`);
    run('chmod', '+x', path);
    download.set(tag, path);
    return path;
}

function digest(path) {
    return `sha256:${createHash('sha256').update(readFileSync(path)).digest('hex')}`;
}

function installed() {
    const packages = JSON.parse(gear('--list-installed', '--json')).installed;
    if (packages.length !== 1) throw new Error('Expected only one AppImage in the test profile');
    return packages[0].path;
}

function integrate(tag) {
    const path = join(directory, assetName);
    copyFileSync(acquire(tag), path);
    gear('--integrate', path, '--yes');
}

async function smokeStart(binary) {
    const child = spawn(binary, [], {
        env: {
            ...process.env,
            XDG_CONFIG_HOME: configHome,
            APPIMAGE_EXTRACT_AND_RUN: '1',
            LIBGL_ALWAYS_SOFTWARE: '1',
            XDG_SESSION_TYPE: 'x11',
            QT_QPA_PLATFORM: 'xcb',
        },
        stdio: 'ignore',
    });
    await new Promise(resolve => setTimeout(resolve, 2500));
    if (child.exitCode !== null) {
        throw new Error(`Updated AppImage exited early with status ${child.exitCode}`);
    }
    child.kill('SIGTERM');
    await new Promise(resolve => child.once('exit', resolve));
}

async function verify(source, target) {
    integrate(source);
    try {
        gear('--update', installed(), '--yes');
        const result = installed();
        if (digest(result) !== assetFor(target).digest) {
            throw new Error(`Gear Lever did not install ${target} from ${source}`);
        }
        await smokeStart(result);
        if (readFileSync(configFile, 'utf8') !== settings) {
            throw new Error('Updated AppImage did not preserve settings');
        }
        console.log(`Gear Lever ${source} -> ${target} verified`);
    } finally {
        gear('--remove', installed(), '--yes');
    }
}

try {
    mkdirSync(config, { recursive: true });
    writeFileSync(configFile, settings);
    const previousStable = releases.find(item => !item.draft && !item.prerelease &&
        item.tag_name !== latest);
    if (previousStable?.assets.some(asset => asset.name === assetName)) {
        await verify(previousStable.tag_name, latest);
    } else if (previousStable) {
        console.log(`::notice title=AppImage update transition::${previousStable.tag_name} used a different asset name. Install ${assetName} once to use the current update channel.`);
    }
    integrate(latest);
    try {
        const updates = JSON.parse(gear('--list-updates', '--json')).updates;
        if (updates.length) throw new Error('The latest stable AppImage was offered an update');
        console.log(`Stable ${latest} has no pending update`);
    } finally {
        gear('--remove', installed(), '--yes');
    }
} finally {
    rmSync(directory, { recursive: true, force: true });
}
