// Invoked by publish.cmd / publish.sh ssh-log-viewer --target android.
// Desktop V* tags and root latest.json are independent from Android universal APKs.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import { presetNodes } from './node-presets.mjs';
import {
  bumpSemver,
  compareReleaseVersions,
  publishFilesBatch,
  readProjectVersion,
  resolveTag,
  updateProjectVersion,
} from '../../release-publisher/publish.mjs';

const android = path.dirname(fileURLToPath(import.meta.url));
const root = path.dirname(android);
const nodeConfig = path.resolve(
  process.env.LV_ANDROID_NODE_CONFIG ||
    process.env.HIS_ANDROID_NODE_CONFIG ||
    path.join(path.dirname(root), 'his-sim-tools', 'config.ini'),
);
const files = { source: 'src-tauri/tauri.conf.json', sync: ['src-tauri/Cargo.toml'] };
const cmd = (exe, args, options = {}) =>
  execFileSync(exe, args, {
    cwd: root,
    windowsHide: true,
    encoding: 'utf8',
    ...options,
  });

function verifyApk(apk, version, buildOnly) {
  const win = process.platform === 'win32';
  const tools = path.join(process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT, 'build-tools');
  const latest = fs
    .readdirSync(tools)
    .filter((v) => /^\d+\.\d+\.\d+$/.test(v))
    .sort((a, b) => a.localeCompare(b, 'en', { numeric: true }))
    .at(-1);
  const bin = (name) => path.join(tools, latest, name + (win ? '.exe' : ''));
  const badging = cmd(bin('aapt2'), ['dump', 'badging', apk]);
  const [major, minor, patch] = version.split('.').map(Number);
  const code = major * 1000000 + minor * 1000 + patch;
  const identity =
    "package: name='com.teee.sshlogviewer.mobile' versionCode='" + code + "' versionName='" + version + "'";
  const native = badging.split(/\r?\n/).find((line) => line.startsWith('native-code:')) || '';
  if (
    !badging.startsWith(identity) ||
    !badging.includes("name='android.permission.REQUEST_INSTALL_PACKAGES'") ||
    !['arm64-v8a', 'armeabi-v7a', 'x86_64'].every((abi) => native.includes("'" + abi + "'"))
  ) {
    throw Error('APK 包名、版本、安装权限或架构与安卓通用测试包不符');
  }
  const java = path.join(process.env.JAVA_HOME, 'bin', win ? 'java.exe' : 'java');
  const report = cmd(java, [
    '-jar',
    path.join(tools, latest, 'lib', 'apksigner.jar'),
    'verify',
    '--verbose',
    '--print-certs',
    apk,
  ]);
  if (
    !report.includes('Number of signers: 1') ||
    !/certificate SHA-256 digest: [a-f0-9]{64}/i.test(report) ||
    !/Verified using v2 scheme .*: true/.test(report) ||
    !/Verified using v3 scheme .*: true/.test(report)
  ) {
    throw Error('APK 签名核验失败');
  }
  cmd(bin('zipalign'), ['-c', '-P', '16', '4', apk]);
  const nodes = presetNodes(nodeConfig);
  if (!buildOnly && !nodes.length) throw Error('请在已配置常用 Web 节点的构建机发布');
  const resources = cmd(bin('aapt2'), ['dump', 'resources', apk]);
  const entry = resources.match(/raw\/lv_web_nodes[\r\n]+\s+\(\)\s+\(file\)\s+(\S+)/)?.[1];
  if (!entry) throw Error('安装包缺少 raw/lv_web_nodes 预置节点资源');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'lv-nodes-'));
  try {
    cmd(path.join(process.env.JAVA_HOME, 'bin', win ? 'jar.exe' : 'jar'), ['xf', apk, entry], { cwd: dir });
    if (fs.readFileSync(path.join(dir, entry), 'utf8') !== JSON.stringify(nodes))
      throw Error('安装包内的预置 Web 节点与发布名单不一致，请重新打包');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
}

function buildClean(output) {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'lv-mobile-'));
  const work = path.join(temp, 'ssh-log-viewer');
  try {
    const copy = (names, cwd, dest) => {
      const data = cmd(
        'git',
        ['ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...names],
        { cwd },
      );
      for (const f of data.split('\0').filter(Boolean)) {
        const from = path.join(cwd, f);
        if (!fs.existsSync(from)) continue;
        const to = path.join(dest, f);
        fs.mkdirSync(path.dirname(to), { recursive: true });
        fs.copyFileSync(from, to);
      }
    };
    copy(['package.json', 'pnpm-lock.yaml', 'pnpm-workspace.yaml', 'src-tauri', 'android'], root, work);
    copy(['shared/toolbox-updater'], path.dirname(root), temp);
    cmd('pnpm', ['install', '--frozen-lockfile'], {
      cwd: work,
      shell: process.platform === 'win32',
      stdio: 'inherit',
    });
    cmd(process.execPath, ['android/build.mjs'], {
      cwd: work,
      stdio: 'inherit',
      env: { ...process.env, CARGO_TARGET_DIR: path.join(temp, 'target'), LV_ANDROID_NODE_CONFIG: nodeConfig },
    });
    fs.mkdirSync(path.dirname(output), { recursive: true });
    fs.copyFileSync(path.join(work, 'android/dist', path.basename(output)), output);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
  }
}

export async function publishAndroid(parent, config, opts) {
  if (opts.arch && opts.arch !== 'universal') throw Error('Log Viewer 安卓包仅提供 universal 架构');
  if (opts.setupServer || opts.replace || opts.saveNotes || opts.buildArgs.length)
    throw Error('安卓通道复用现有路由，请使用新版本号和 android/docs/releases 下的说明');
  const url = config.server.publicOrigin.replace(/\/+$/, '') + '/' + parent.remoteSlug + '/android';
  const project = {
    id: 'ssh-log-viewer-android',
    displayName: 'Log Viewer Android',
    assetPrefix: parent.assetPrefix,
    remoteSlug: parent.remoteSlug,
    remoteRoot: config.server.remoteBaseDir.replace(/\/+$/, '') + '/' + parent.remoteSlug + '/android',
    publicBase: url,
    platforms: { android: { arches: ['universal'], platform: 'android', extension: '.apk' } },
  };
  let version = readProjectVersion(android, files, true);
  if (opts.bump || opts.setVersion) {
    if (opts.dryRun || opts.skipBuild || opts.installer) throw Error('请在构建安卓包时递增版本');
    const next = opts.setVersion || bumpSemver(version, opts.bump);
    if (compareReleaseVersions(next, version) <= 0) throw Error('安卓版本号必须增加');
    version = updateProjectVersion(android, files, next).version;
  }
  const tag = resolveTag(version, opts.tag);
  const apk = opts.installer
    ? path.resolve(opts.installer)
    : path.join(android, 'dist', 'ssh-log-viewer-' + version + '-android-test.apk');
  if (!opts.installer && !opts.skipBuild) {
    if (opts.clean) buildClean(apk);
    else cmd(process.execPath, ['android/build.mjs'], { stdio: 'inherit' });
  }
  verifyApk(apk, version, opts.buildOnly);
  console.log('Android ' + tag + ' 通用包已核验 ' + apk);
  if (opts.buildOnly) return;
  const notesFile = opts.notesFile
    ? path.resolve(opts.notesFile)
    : path.join(android, 'docs/releases', tag + '.md');
  const notes = opts.notes || fs.readFileSync(notesFile, 'utf8');
  if (!opts.dryRun) {
    const response = await fetch(url + '/latest.json', {
      cache: 'no-store',
      signal: AbortSignal.timeout(15000),
    });
    if (response.ok) {
      const current = (await response.json()).tag_name;
      if (!/^V\d+\.\d+\.\d+$/.test(current) || compareReleaseVersions(version, current.slice(1)) <= 0)
        throw Error('安卓通道已有同版本或更新版本，请递增版本号');
    } else if (response.status !== 404) throw Error('无法读取安卓清单，HTTP ' + response.status);
  }
  const result = await publishFilesBatch({
    project,
    config,
    projectDir: android,
    independentChannel: true,
    tag,
    notes,
    dryRun: opts.dryRun,
    files: [{ path: apk, kind: 'installer', target: 'android', arch: 'universal' }],
    serverOverrides: { host: opts.host, user: opts.user, port: opts.port, key: opts.key, proxy: opts.proxy },
  });
  console.log(result.status, result.manifestUrl);
  console.log(result.uploadedUrls[0].url);
}
