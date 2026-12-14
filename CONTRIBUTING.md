# Contributing to Bridge

See the [README contribution terms](README.md#contributing) for the Microsoft
CLA and Code of Conduct.

## Build and run

Install Node 26.5.0, npm 11.17.0, Rust 1.98.1 and the
[Tauri system prerequisites](https://v2.tauri.app/start/prerequisites/) for your
operating system. Install Rust through rustup so the `cargo +1.98.1` checks work.
Mac builds also need the Xcode Swift compiler.
Rust is pinned in `app/src-tauri/rust-toolchain.toml`.

From the repository root:

```sh
cd app
npm ci
npm run tauri dev
```

The default window is 1280×800, with a 540×640 minimum. The native smoke walk also captures a 540×900 content area in both system themes.

This opens the native app with frontend hot reload. You can edit the UI without
a VM; running an agent needs the local development image described below.
Dependency lifecycle scripts are disabled in `app/.npmrc`. Do not enable them
globally to install dependencies.

## Preview the UI in a browser

For quick UI work without a VM, start the dev server from `app/` with `npm run dev` and open `http://127.0.0.1:1420/?scenario=fresh`. In development builds only, a `scenario` query loads a scripted stand-in for the native commands (`app/src/preview/backend.ts`), so screens can be walked and captured in any browser. Scenarios are `fresh`, `ready`, `connected`, `restart`, `ghMissing`, `ghSignedOut`, `runFails` and `vmFailed`. Add `speed=20` to shorten waits, `clean` to hide the scenario toolbar and `page=Home`, `Overview`, `Designer` or `Clusters` to open that page. Like the app, the preview opens on Welcome while nothing is set up (`fresh`, `ghMissing`, `ghSignedOut`, `vmFailed`), on Clusters while setup is in progress (`restart`), and on Home once a workspace is ready (`ready`, `connected`, `runFails`, `clusterReady`). The preview is not native verification: it never runs a VM, an agent or a model.

These scenarios open states the ordinary walk can't reach. The workspace ones open on This computer (`wsReadyNoAi` on Clusters), `memoryLow`, `checkAtStart`, `noWorkspace`, the `first…` and the `copilot…` ones open on Welcome in the guided first run, the `job…` ones on a saved job's setup screen, and the rest open on Home; the steps say where the state appears, starting from Clusters unless they name another page.

| Scenario | State | Where it appears |
| --- | --- | --- |
| `memoryLow` | Not enough installed memory | Start with an example → Set up |
| `checkAtStart` | A build that checks virtualization and memory only when the workspace starts, as release builds do: the choice reads as normal and Continue stays on | Start with an example → Set up |
| `wsStopped` | Workspace stopped | Opens there |
| `wsCouldntStart` | Workspace couldn't start | Opens there |
| `wsForced` | Workspace forcibly stopped | Opens there |
| `wsExited` | The running workspace stopped unexpectedly; Restart workspace starts it again without quitting | Opens there |
| `wsUpdate` | This version needs a new workspace | Opens there |
| `wsRestore` | Interrupted update, restore offered | Opens there |
| `wsRecovery` | Interrupted update, setup incomplete | Opens there |
| `wsVersionUnsupported` | The workspace uses different cluster files; Start a fresh workspace sits beside Open the matching Bridge version | Opens there |
| `wsStarting` | First setup, the workspace starting with its progress; Connect the AI checks the GitHub sign-in at once and waits with the account and model | Opens there |
| `wsReadyNoAi` | A first setup left with the workspace ready and no AI: the setup card keeps What's inside and Start a fresh workspace… | Opens on Clusters; This computer → Connect the AI |
| `wsReinstall` | Reopened after a first install that never booted: native retired it at launch and installs again from the start, as an ordinary first install | Opens there |
| `firstDownloadFails` | First run: the workspace download fails partway, then Try again finishes it | Start with an example → Set up → Continue |
| `firstCached` | First run on a computer that already has the workspace's download: Welcome and the choice say Already downloaded | Welcome, then Start with an example → Set up |
| `firstTestFails` | First run: the first agent's test fails | Start with an example → Set up → Continue, then Connect the AI |
| `firstTestStale` | First run: the first test's result is from an earlier edit, so it needs running again | Start with an example → Set up → Continue, then Connect the AI |
| `firstTestUnknown` | First run: the first test's result can't be confirmed | Start with an example → Set up → Continue, then Connect the AI |
| `copilotDenied` | First run: GitHub Copilot isn't available to the signed-in account, shown while the workspace downloads, with Use your own API key | Start with an example → Set up → Continue, then Connect the AI |
| `copilotModelFallback` | First run: the account's models don't include the usual one, so another is preselected and named on the card | Start with an example → Set up → Continue, then Connect the AI |
| `copilotNoModel` | First run: the account offers no model Bridge can use for agents | Start with an example → Set up → Continue, then Connect the AI |
| `copilotUnreachable` | First run: this computer can't reach GitHub Copilot; Check again asks again | Start with an example → Set up → Continue, then Connect the AI |
| `copilotChoiceGone` | First run: a saved model choice is no longer offered, so the card asks for another | Start with an example → Set up → Continue, wait for the workspace, then Connect the AI |
| `keyRejected` | API key not accepted | This computer → Manage → Your own API key, enter a key starting `sk-`, Connect the AI |
| `keyUnsupported` | The workspace's image can't use an API key: refused before anything is saved or sent | As `keyRejected` |
| `aiMismatch` | Saved AI connection from an earlier setup | This computer → Manage → Connect the AI |
| `aiStuck` | The workspace refuses to remove the previous AI connection: Check again once, then Start a fresh workspace, its confirmation, the replacement and the first-setup screen it lands on | This computer → Manage → Connect the AI, Check again, then Start a fresh workspace twice |
| `aiUnknown` | The workspace may keep an AI connection Bridge can't name (an earlier connect never answered): Start a fresh workspace is offered at once | This computer → Manage → Connect the AI |
| `freshStopUnconfirmed` | Start a fresh workspace refused because the workspace's stop can't be confirmed | This computer → Manage → What's inside → Start a fresh workspace…, then Start a fresh workspace |
| `freshReclaimable` | Start a fresh workspace can't delete the previous workspace, and names its folder as space to reclaim | As `freshStopUnconfirmed`, then wait for the deletion |
| `freshDownload` | The confirmation says first install downloads the workspace again, and how much | As `freshStopUnconfirmed`, up to the confirmation |
| `freshInterrupted` | A fresh workspace set aside but not finished: Finish starting a fresh workspace, the workspace kept stopped until then | Opens there |
| `freshConflict` | Folders Bridge didn't expect while finishing a fresh workspace, named with what to do | Opens there |
| `freshBlocked` | After a workspace update: the stuck AI card keeps Check again and says why a fresh workspace isn't available | This computer → Manage → Connect the AI, then Check again |
| `clusterDenied` | Cluster access denied | `team-dev` → Use this cluster |
| `clusterUnreachable` | Can't reach the cluster | `team-dev` |
| `clusterContexts` | kubectl contexts with one Orka installation (`team-dev`), two (`team-shared`), none (`kind-scratch`) and one that needs a ServiceAccount (`team-restricted`) | Add a cluster → kubectl context, then choose one; `team-restricted` asks for a ServiceAccount after Use this cluster |
| `sendBlocked` | Send blocked by destination checks | `team-dev` → Use this cluster → Open your agent |
| `sendRunning` | Send running on the cluster (until cancelled) | As `sendBlocked`, then Send and run tests |
| `sendFailed` | Send finished with a failing test, recorded under `web-reader` in Overview | As `sendRunning` |
| `sendPassed` | Send finished with every test passing; Overview then lists `team-dev` under `web-reader`, as a recorded Send does | As `sendRunning` |
| `sendLocalFailed` | Local test failed, cluster ready to send | As `sendBlocked`, then Run tests, then Send and run tests for the warning |
| `testIncomplete` | First test is incomplete | Designer, or add `page=Designer` |
| `runStale` | Local result from before your last edit | Designer, or add `page=Designer` |
| `overviewEmpty` | No saved agents yet | Overview, or add `page=Overview` |
| `navThinking` | The Navigator thinking about an answer, with Stop | Opens there |
| `navReplyFailed` | The Navigator couldn't answer | Opens there |
| `navNoModel` | No model connected: the message box is disabled | Opens there (the same as `ready`) |
| `navExplain` | The Navigator explains Orka with a card of terms | Opens there |
| `navTask` | A proposed task card; Edit, then Create task runs it to Succeeded; Stop task while it runs cancels it | Opens there |
| `navTaskFails` | As `navTask`, but the task fails | Opens there, then Create task |
| `navAgent` | A proposed agent card; Create agent writes the file | Opens there |
| `noWorkspace` | First run on a build without the local cluster, as on Linux: Welcome's job box is off and says why, On this computer is unavailable and the cluster is chosen; every page names the cluster route | Welcome; I already run Orka on a cluster, then Details on This computer |
| `noWorkspaceChosen` | The same build reopened after this computer was chosen earlier, with `team-dev` remembered: Bridge opens on Home, not on a setup that can't move | Opens on Home; Clusters → `team-dev` → Use, then Use this cluster |
| `navTooOld` | The workspace on this computer is too old for the Navigator: the message box is disabled and no starters are offered, with Open Designer (and Switch to a cluster connected in this run) | Opens there |
| `jobSaved` | First run with a job saved from Welcome: the job's setup screen, with the job, Discard job and Continue setup; its three steps say Run your job | Opens there; Continue setup for the three-step progress |
| `jobReady` | A saved job with the workspace ready and the AI connected: Connect the AI starts the job and its run screen replaces setup, drafting, working on and reviewing it, with Stop the job, until it is reviewed done; Continue to Bridge leaves the guided first run for Home; from then on This computer reads as the ready workspace with the AI connected, the job kept beside it as Saved job, where View job result opens the result again and Discard job removes it | Opens there; Connect the AI |
| `jobPartly` | As `jobReady`, reviewed as done in part, with what is still missing | As `jobReady` |
| `jobNotDone` | As `jobReady`, reviewed as not done | As `jobReady` |
| `jobUnknown` | As `jobReady`, but the answer can't be reviewed: Result unknown, with the answer kept and Run again | As `jobReady` |
| `jobBusy` | As `jobReady`, while the example's test holds the workspace: the run screen waits for the workspace, then starts the job | As `jobReady` |
| `jobQuestion` | As `jobReady`, but the job is `Compare two approaches` with no approaches named: the answer asks which two, and the review passes it | As `jobReady` |
| `jobUnreadable` | A saved job Bridge can't read: Saved job needs attention, with Discard unreadable job | Opens there |

The Navigator answers in every scenario with the AI connected, with scripted replies chosen by the question: a link or checksum gets a task card, "agent" an agent card, "new to Orka" an explanation, and a repo, monitor or charter question an explanation with no card, as Bridge can't set those up yet. It runs on the selected place: in `clusterReady`, choose `team-dev` in the Orka switcher and the Navigator and Try a task run there; in `clusterUnreachable` it shows the can't-reach card.

In Try a task, `web-reader` fetches the page a task names, by a URL or a bare host such as `dl.k8s.io`, so its result shows Used a tool.

In every scenario a local test run can be stopped while it runs, and a finished run is recorded for Overview with its time, as native local results are. A run keeps the files it started from, so editing the agent afterwards shows its result as not run since your edit.

## Run with a local VM

Local VM development needs a debug build on Windows x64 or Apple silicon Mac.
Set `BRIDGE_DEV_IMAGE_DIR` to a folder containing all four matching files:

- `boot-assets.json`
- `os.kernel`
- `os.initrd`
- `os.qcow2` on Windows, or `os.raw` on Mac

The files must match the sizes and SHA-256 hashes in
[`dev_image.rs`](app/src-tauri/src/dev_image.rs). Do not mix files from different
builds or convert the disk format. Ask a maintainer for a matching development
image. [The guest image build guide](images/guest/README.md) describes image
preparation, but does not reproduce these pinned files. Bridge installs private
copies; it does not modify this source folder. A previously installed compatible image can reopen without it.

### Windows x64

Enable Windows Hypervisor Platform. Bridge uses WHPX, not WSL or a host QEMU
installation. Extract `bridge-windows-runtime-portable.zip` to `native\qemu`
beside the executable. Its `provenance\runtime-manifest.json` must match the pin
in [`local_vm_native.rs`](app/src-tauri/src/local_vm_native.rs). Keep the tree
and notices intact. See [the Windows runtime producer](runtime/windows/README.md)
for artifact download instructions.

From `app/`, in PowerShell:

```powershell
$env:BRIDGE_DEV_IMAGE_DIR = 'C:\path\to\image'
npm run tauri -- build --debug --no-bundle -- --locked
```

Still in `app/`, place the QEMU tree at `src-tauri\target\debug\native\qemu`,
then launch the app:

```powershell
.\src-tauri\target\debug\orka-bridge.exe
```

The `bridge-windows-x64` CI artifact already includes the pinned QEMU tree at
`native\qemu` and its `QEMU-SOURCE.txt` notice, copied unchanged from a
published release and checked against the pin. Extract the whole artifact and
keep its layout. `orka-bridge.exe` is a release build and cannot use the local
development image. Beside it, `orka-bridge-development.exe` is an
embedded-frontend debug build that can: set `BRIDGE_DEV_IMAGE_DIR` in
PowerShell and run it from that shell.

### Apple silicon Mac

From `app/`:

```sh
BRIDGE_DEV_IMAGE_DIR=/path/to/image npm run tauri dev
```

Mac builds compile and ad-hoc sign the bundled VM helper automatically.
See [the helper build instructions](app/src-tauri/native/macos/README.md).
Intel Macs can build the app but cannot run its local VM. Both pinned images
support model Connect, the workspace catalog and the example agent.

In Clusters, dismiss the welcome with Start with an example (it returns at each launch until a workspace or cluster is set up), then press Set up
on This computer's place and Continue after its computer checks. On Windows and
Apple-silicon Mac, the running VM unlocks Use GitHub sign-in, which needs GitHub CLI already installed and signed
in to github.com. Bridge does not install it or open browser sign-in. Starting
a VM alone does not verify model inference. Local images are debug-only;
release builds ignore `BRIDGE_DEV_IMAGE_DIR`. Supported release builds select
reviewed hash-pinned images from the image-only prerelease and download them
anonymously. Before that prerelease is published, startup reports a missing-image
download error; it never falls back to GitHub credentials. A release candidate
still needs the [preview walks](docs/preview.md) before app publication.

## Reopen and remove the saved sign-in

After **Quit Bridge**, reopen Bridge and use **Use GitHub sign-in**
once the workspace is running. Bridge reuses its native-store copy without
reading GitHub CLI again. A new VM boot first disconnects the prior owned model
route. This requires an image built with the retained-connection cleanup handler;
older development images cannot reconnect across boots. Build and pin the new
guest together with its matching app and a new source-bound state compatibility
ID. New guest replies are not supported by older app builds.

While the workspace is running, choose **Remove sign-in** in the model section
before removing Bridge. This stops the owned model route, clears its guest
credential and removes only Bridge's native-store copy. You can connect again.
GitHub CLI remains signed in; removal is not token revocation. A failed or
unknown guest cleanup keeps the saved sign-in for another explicit attempt.
An interrupted first Connect with no acknowledged connection identity, or a
completed disconnect whose host update was lost before another VM boot, may
still require maintainer help. Bridge never guesses an identity or deletes
metadata to bypass cleanup.

## Checks

From `app/`, run the [contributor checks in AGENTS.md](AGENTS.md#checks).
Build frontend assets before Rust checks because Tauri embeds them. In addition,
check the debug-only engine and local-image code:

```sh
cargo +1.98.1 test --manifest-path src-tauri/Cargo.toml --locked --test engine
cargo +1.98.1 test --manifest-path src-tauri/Cargo.toml --locked --lib --test dev_image_profile
cargo +1.98.1 clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
npm audit
npm audit --omit=dev
```

Do not apply forced major-version audit fixes blindly. CI runs frontend checks
and native Windows and Mac builds. Its Mac smoke walk captures navigation in
both system themes under `native-walk/` in the `bridge-macos-arm64` artifact.
Review those captures for visible changes; they do not exercise a real VM or
model connection.

Each capture keeps the text OCR read beside it in `<name>.ocr.txt`. A failed
check prints its reason followed by the latest capture's text, and writes the
reason above that text in the capture's file, so an unrendered page can be told
apart from a page showing a different state.

## Platform builds

From `app/`, build a Windows x64 release executable:

```sh
npm run tauri -- build --no-bundle -- --locked
```

For an Apple silicon Mac app bundle:

```sh
npm run tauri -- build --bundles app --no-sign --no-binary-patching -- --locked
```

Preserve the bundled third-party notices when redistributing builds. Mac bundles
include them in Resources; Windows artifacts place them beside the executable.
CI artifacts expire after three days. They are unsigned test builds, not
installers or releases. Windows needs WebView2; browser-downloaded Mac builds
may be blocked by Gatekeeper.

## Where things live

- `app/src/`: React UI and frontend tests.
- `app/src-tauri/`: Rust shell, native commands and tests.
- `app/src-tauri/native/macos/`: Swift VM helper.
- `runtime/`: VM protocol, guest endpoint and Windows QEMU build.
- `images/`: Guest image build, packaging and validation.
- `docs/`: Roadmap and shared-cluster design.
- `app/src/home/navigator/`: The Navigator's instructions and the digest of Bridge and Orka docs it answers from.
  Regenerate the digest with `node scripts/navigator-digest.mjs --orka <path to an orka checkout>` after either set of
  docs changes; `--check` reports a stale digest. `size.test.ts` keeps both inside one Agent create request.
- `.github/workflows/checks.yml`: App checks, artifacts and native smoke walk.

Keep renderer input separate from native credentials and VM ownership. Preserve
Microsoft project files and third-party notices, and do not edit generated
lockfiles by hand.
