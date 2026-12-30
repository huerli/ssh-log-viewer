import { spawnSync } from 'node:child_process';
import { randomBytes, createHash } from 'node:crypto';
import { readFileSync, existsSync, writeFileSync, copyFileSync, readdirSync, mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { presetNodes } from './node-presets.mjs';

const root = dirname(fileURLToPath(import.meta.url));
const { version } = JSON.parse(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'));
const cargo = readFileSync(join(root, 'src-tauri/Cargo.toml'), 'utf8');
if (!/^\d+\.\d{1,3}\.\d{1,3}$/.test(version) || cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1] !== version)
  throw Error('请使用统一发布工具同步 Android 版本号');
const win = process.platform === 'win32';
const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT;
if (!sdk || !process.env.JAVA_HOME) throw Error('请设置 ANDROID_HOME、JAVA_HOME 和 NDK_HOME');
const java = (tool) => join(process.env.JAVA_HOME, 'bin', tool + (win ? '.exe' : ''));
const installed = readdirSync(join(sdk, 'build-tools')).filter((v) => /^\d+\.\d+\.\d+$/.test(v));
const buildTools = join(
  sdk,
  'build-tools',
  installed.sort((a, b) => a.localeCompare(b, 'en', { numeric: true })).at(-1) || '35.0.0',
);
const cli = resolve(root, '../node_modules/@tauri-apps/cli/tauri.js');
const generated = join(root, 'src-tauri/gen/android');
const main = join(generated, 'app/src/main');
const nodes = presetNodes(
  process.env.LV_ANDROID_NODE_CONFIG ||
    process.env.HIS_ANDROID_NODE_CONFIG ||
    resolve(root, '../../his-sim-tools/config.ini'),
);
const output = resolve(root, 'dist');
const run = (command, args, env = process.env) => {
  const result = spawnSync(command, args, { cwd: root, env, stdio: 'inherit', windowsHide: true });
  if (result.error) throw result.error;
  if (result.status !== 0) throw Error(`${command} 退出码 ${result.status}`);
};
const tauri = (...args) => run(process.execPath, [cli, 'android', ...args]);
if (!existsSync(cli)) throw Error('请先在 ssh-log-viewer 根目录执行 pnpm install');
if (!existsSync(join(generated, 'gradlew'))) tauri('init', '--ci', '--skip-targets-install');

const properties = join(generated, 'gradle.properties');
if (!readFileSync(properties, 'utf8').includes('kotlin.incremental=false')) {
  writeFileSync(
    properties,
    '\n# Android sources and the Cargo cache can live on different drives.\nkotlin.incremental=false\n',
    { flag: 'a' },
  );
}

const packageDir = 'com/teee/sshlogviewer/mobile';
const task = join(generated, 'buildSrc/src/main/java', packageDir, 'kotlin/BuildTask.kt');
const kotlin = readFileSync(task, 'utf8')
  .replace(/val executable = .*/, () => `val executable = """${process.execPath}"""`)
  .replace(
    /val args = listOf\(.*android-studio-script.*/,
    () => `val args = listOf("""${cli}""", "android", "android-studio-script")`,
  );
if (!kotlin.includes(`"""${cli}"""`)) throw Error('请检查本地 Tauri CLI 的 Android 构建模板');
writeFileSync(task, kotlin);

for (const source of ['MainActivity.kt', 'UpdateInstaller.kt'])
  copyFileSync(join(root, 'platform', source), join(main, 'java', packageDir, source));
mkdirSync(join(main, 'res/drawable'), { recursive: true });
copyFileSync(join(root, 'platform/ic_logviewer.xml'), join(main, 'res/drawable/ic_logviewer.xml'));

const manifest = join(main, 'AndroidManifest.xml');
const xml = readFileSync(manifest, 'utf8')
  .replace(
    /\s*<uses-permission android:name="android\.permission\.(?:ACCESS_LOCAL_NETWORK|REQUEST_INSTALL_PACKAGES|UPDATE_PACKAGES_WITHOUT_USER_ACTION)"\s*\/>/g,
    '',
  )
  .replace(
    '<uses-permission android:name="android.permission.INTERNET" />',
    '$&\n    <uses-permission android:name="android.permission.ACCESS_LOCAL_NETWORK" />' +
      '\n    <uses-permission android:name="android.permission.REQUEST_INSTALL_PACKAGES" />' +
      '\n    <uses-permission android:name="android.permission.UPDATE_PACKAGES_WITHOUT_USER_ACTION" />',
  )
  .replace(/\s*<receiver android:name="\.UpdateReceiver" android:exported="false"\s*\/>/g, '')
  .replace(
    '</application>',
    '    <receiver android:name=".UpdateReceiver" android:exported="false" />\n    </application>',
  )
  .replace(/android:icon="[^"]*"/, 'android:icon="@drawable/ic_logviewer"')
  .replace(/\s*android:allowBackup="[^"]*"/, '')
  .replace('<application', '<application android:allowBackup="false"')
  .replace(/\s*android:windowSoftInputMode="[^"]*"/, '')
  .replace(/\s*android:screenOrientation="[^"]*"/, '')
  .replace(/\s*android:configChanges="[^"]*"/, '')
  .replace(
    '<activity',
    '<activity android:windowSoftInputMode="adjustResize"' +
      ' android:screenOrientation="fullUser"' +
      ' android:configChanges="orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode"',
  );
if (
  !xml.includes('android.permission.REQUEST_INSTALL_PACKAGES') ||
  !xml.includes('.UpdateReceiver') ||
  !xml.includes('android:screenOrientation="fullUser"') ||
  !xml.includes(
    'android:configChanges="orientation|keyboardHidden|keyboard|screenSize|locale|smallestScreenSize|screenLayout|uiMode"',
  )
)
  throw Error('生成的 Android 清单没有包含应用内安装权限、回调或屏幕方向配置');
writeFileSync(manifest, xml);

mkdirSync(join(main, 'res/raw'), { recursive: true });
writeFileSync(join(main, 'res/raw/lv_web_nodes.json'), JSON.stringify(nodes));
console.log('预置 Web 节点数量', nodes.length);

writeFileSync(
  join(main, 'res/values/strings.xml'),
  `<resources>
    <string name="app_name">Log Viewer</string>
    <string name="main_activity_title">Log Viewer</string>
</resources>
`,
);

tauri('build', '--ci', '--apk', '--target', 'aarch64', 'armv7', 'x86_64');

const identity = join(homedir(), '.android', 'log-viewer-mobile-test');
mkdirSync(identity, { recursive: true, mode: 0o700 });
const password = join(identity, 'password');
const store = join(identity, 'test.p12');
if (!existsSync(password) && !existsSync(store))
  writeFileSync(password, randomBytes(32).toString('hex'), { mode: 0o600, flag: 'wx' });
const signingEnv = { ...process.env, LV_TEST_STORE_PASSWORD: readFileSync(password, 'utf8').trim() };
if (!existsSync(store))
  run(
    java('keytool'),
    [
      '-genkeypair',
      '-keystore',
      store,
      '-alias',
      'lv-test',
      '-keyalg',
      'RSA',
      '-keysize',
      '3072',
      '-storetype',
      'PKCS12',
      '-validity',
      '3650',
      '-dname',
      'CN=LogViewerMobile Test',
      '-storepass:env',
      'LV_TEST_STORE_PASSWORD',
    ],
    signingEnv,
  );
const unsigned = join(
  generated,
  'app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk',
);
const aligned = join(generated, 'app/build/aligned-test.apk');
const align = join(buildTools, win ? 'zipalign.exe' : 'zipalign');
const apk = join(output, `ssh-log-viewer-${version}-android-test.apk`);
mkdirSync(output, { recursive: true });
run(align, ['-P', '16', '-f', '4', unsigned, aligned]);
const signer = ['-jar', join(buildTools, 'lib/apksigner.jar')];
run(
  java('java'),
  [
    ...signer,
    'sign',
    '--ks',
    store,
    '--ks-key-alias',
    'lv-test',
    '--ks-pass',
    'env:LV_TEST_STORE_PASSWORD',
    '--v1-signing-enabled',
    'true',
    '--v2-signing-enabled',
    'true',
    '--v3-signing-enabled',
    'true',
    '--v4-signing-enabled',
    'false',
    '--out',
    apk,
    aligned,
  ],
  signingEnv,
);
run(java('java'), [...signer, 'verify', '--verbose', '--print-certs', apk]);
run(align, ['-c', '-P', '16', '4', apk]);
console.log(`${apk}\nSHA-256 ${createHash('sha256').update(readFileSync(apk)).digest('hex')}`);
