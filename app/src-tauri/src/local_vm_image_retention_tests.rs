//! Reopening an installation that another engine's catalog entry installed. No K3s image is
//! released, so these tests put verified fixture images in the catalog on their own thread only.
use super::*;
use crate::runtime as fixture_runtime;
use crate::runtime::image_install::PreparedImage;
use crate::runtime::journal::Journal;
use crate::runtime::types::{BackendKind, RuntimeError};
use serde_json::{json, Value};
use std::{cell::RefCell, fs, path::PathBuf};

#[allow(dead_code)] // Each user of the shared fixture calls only some of it.
mod fixture {
    include!("../tests/support/runtime_image_fixture.rs");
}

const TARGETS: [ImageTarget; 2] = [ImageTarget::WindowsAmd64, ImageTarget::MacosArm64];
const ENGINES: [LocalEngine; 2] = [LocalEngine::Kind, LocalEngine::K3s];

thread_local! {
    static CATALOG: RefCell<Vec<(LocalEngine, ReleaseImage)>> = const { RefCell::new(Vec::new()) };
    static PINS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

pub(super) fn pins() -> Option<Value> {
    PINS.with_borrow(Clone::clone)
}

/// The checked-in K3s policy plus one stand-in kmx build for each platform.
struct PinnedKmx;
impl PinnedKmx {
    fn new() -> Self {
        let mut pins: Value =
            serde_json::from_slice(include_bytes!("../../../images/guest/k3s-versions.json"))
                .unwrap();
        for arch in ["amd64", "arm64"] {
            pins["localKmx"][arch] =
                json!({"version": "v1", "revision": "3".repeat(40), "sha256": "b".repeat(64)});
        }
        PINS.set(Some(pins));
        Self
    }
}
impl Drop for PinnedKmx {
    fn drop(&mut self) {
        PINS.take();
    }
}

pub(super) fn catalog(target: ImageTarget, engine: LocalEngine) -> Option<ReleaseImage> {
    CATALOG.with_borrow(|entries| {
        entries
            .iter()
            .find(|(listed, image)| *listed == engine && image.pin.target == target)
            .map(|(_, image)| image.clone())
    })
}

struct Listed;
impl Listed {
    fn new(entries: &[(LocalEngine, &ReleaseImage)]) -> Self {
        CATALOG.set(entries.iter().map(|(e, i)| (*e, (*i).clone())).collect());
        Self
    }
}
impl Drop for Listed {
    fn drop(&mut self) {
        CATALOG.take();
    }
}

fn other(engine: LocalEngine) -> LocalEngine {
    match engine {
        LocalEngine::Kind => LocalEngine::K3s,
        LocalEngine::K3s => LocalEngine::Kind,
    }
}

fn verified(
    path: &std::path::Path,
    target: ImageTarget,
    engine: LocalEngine,
    image_id: &str,
) -> VerifiedImageSet {
    fs::create_dir(path).unwrap();
    let pins = pins().unwrap();
    let base: Value =
        serde_json::from_slice(include_bytes!("../../../images/guest/versions.json")).unwrap();
    let arch = match target {
        ImageTarget::WindowsAmd64 => "amd64",
        ImageTarget::MacosArm64 => "arm64",
    };
    let state = match engine {
        LocalEngine::Kind => "kind-state",
        LocalEngine::K3s => K3S_STATE,
    };
    fixture::verified_with_manifest(path, target, Some(state), Some(image_id), |m| {
        if engine == LocalEngine::Kind {
            return;
        }
        let platform = &pins["platforms"][arch];
        let source = &base["sourceOfflineProfile"];
        let kmx = &pins["localKmx"][arch];
        let components = &mut m["components"];
        components["versionPolicySha256"] = policy_digest(&pins).unwrap().into();
        components["kmxProfileSha256"] = source["profileSha256"].clone();
        components["orka"]["mode"] = "source".into();
        components["orka"]["identity"] = base["orkaSource"].clone();
        components["orka"]["chartSha256"] = source["chartSha256"].clone();
        components["inputSchemaVersion"] = "bridge-guest-inputs/v2".into();
        components["kubernetes"]["version"] = pins["version"].clone();
        components["kind"]["sha256"] = platform["kindSha256"].clone();
        let tools = components["tools"].as_array_mut().unwrap();
        for tool in tools.iter_mut().filter(|t| t["name"] == "kind") {
            tool["sha256"] = platform["kindSha256"].clone();
        }
        for (name, version, sha256) in [
            ("k3s", &pins["version"], &platform["k3s"]["sha256"]),
            (
                "k3s-airgap",
                &pins["version"],
                &platform["k3s-airgap"]["sha256"],
            ),
            ("kmx", &kmx["version"], &kmx["sha256"]),
            (
                "kmx-offline-manifest",
                &kmx["version"],
                &json!("c".repeat(64)),
            ),
            ("orka-images", &kmx["version"], &source["artifactsSha256"]),
        ] {
            tools.push(json!({"name": name, "version": version, "sha256": sha256}));
        }
        tools.sort_by_key(|t| t["name"].as_str().unwrap().to_owned());
    })
}

fn profile(image: &VerifiedImageSet) -> ReleaseImage {
    let image = image.image();
    let mut profile = release_image(
        image.target(),
        image.manifest_bytes(),
        &image.identity().manifest_sha256,
        "fixture",
    )
    .unwrap();
    profile.pin.accepted_schema_sha256 = format!(
        "{:x}",
        Sha256::digest(include_bytes!("../../../images/manifest.schema.json"))
    );
    profile
}

/// An installation holding `retained`, opened by an app whose selected image is `selected`.
struct Scene {
    _temp: tempfile::TempDir,
    _pins: PinnedKmx,
    root: PathBuf,
    journal: Journal,
    retained: ReleaseImage,
    selected: ReleaseImage,
}
impl Scene {
    fn new(target: ImageTarget, engine: LocalEngine) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pins = PinnedKmx::new();
        let installed = verified(&temp.path().join("old"), target, engine, "retained-image");
        let retained = profile(&installed);
        let selected = profile(&verified(
            &temp.path().join("new"),
            target,
            other(engine),
            "selected-image",
        ));
        assert!(engine.matches(&retained) && other(engine).matches(&selected));
        let backend = match target {
            ImageTarget::MacosArm64 => BackendKind::Apple,
            ImageTarget::WindowsAmd64 => BackendKind::Qemu,
        };
        let root = temp.path().join("local-vm-v1");
        let journal = Journal::create(&root, backend, vec![1]).unwrap();
        let (_send, closed) = tokio::sync::watch::channel(false);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(
                PreparedImage::from_verified(installed)
                    .unwrap()
                    .materialize(
                        &journal
                            .image_target(&retained.state_compatibility_id)
                            .unwrap(),
                        closed,
                        |_| {},
                    ),
            )
            .unwrap();
        Self {
            _temp: temp,
            _pins: pins,
            root,
            journal,
            retained,
            selected,
        }
    }

    fn list(&self, engine: LocalEngine) -> Listed {
        Listed::new(&[(engine, &self.retained), (other(engine), &self.selected)])
    }

    fn source(&self, profile: &ReleaseImage) -> ImageSource {
        ImageSource::Pinned {
            profile: Box::new(profile.clone()),
            host: HostTarget {
                target: profile.pin.target,
                host_version: "99.0".into(),
                app_version: "1.0.0".into(),
            },
        }
    }

    fn other_k3s(&self) -> ReleaseImage {
        let path = self._temp.path().join("other-k3s");
        let target = self.selected.pin.target;
        profile(&verified(&path, target, LocalEngine::K3s, "other-image"))
    }

    fn refuses(&self, selected: &ReleaseImage) -> ImageError {
        let mut source = self.source(selected);
        let error = match open_selected(&mut source, &self.journal) {
            Err(RuntimeError::Image(error)) => error,
            Err(error) => panic!("unexpected refusal: {error:?}"),
            Ok(_) => panic!("installation opened"),
        };
        assert_eq!(pinned(&source), selected.pin.manifest_sha256);
        error
    }
}

fn pinned(source: &ImageSource) -> &str {
    match source {
        ImageSource::Pinned { profile, .. } => &profile.pin.manifest_sha256,
        #[cfg(debug_assertions)]
        ImageSource::Development => panic!("development source"),
    }
}

#[test]
fn a_retained_installation_keeps_its_own_engine_profile() {
    for target in TARGETS {
        for engine in ENGINES {
            let s = Scene::new(target, engine);
            let _listed = s.list(engine);
            let mut source = s.source(&s.selected);
            // The second open starts from the reassigned profile.
            for _ in 0..2 {
                let image = open_selected(&mut source, &s.journal).unwrap();
                assert_eq!(
                    image.identity().manifest_sha256,
                    s.retained.pin.manifest_sha256
                );
                assert_eq!(pinned(&source), s.retained.pin.manifest_sha256);
                assert_eq!(source.compatibility(), s.retained.state_compatibility_id);
            }
        }
    }
}

#[test]
fn a_tampered_binding_is_refused_before_the_profile_changes() {
    for target in TARGETS {
        for engine in ENGINES {
            let s = Scene::new(target, engine);
            let _listed = s.list(engine);
            let path = s.root.join("image-binding.json");
            let original = fs::read(&path).unwrap();
            // Each edit keeps a well-formed binding that still names the retained manifest.
            let edits: [fn(&mut Value); 5] = [
                |b| b["identity"]["imageId"] = "other-image".into(),
                |b| b["identity"]["stateCompatibilityId"] = "other-state".into(),
                |b| b["identity"]["buildSourceCommit"] = "b".repeat(40).into(),
                |b| b["os"]["initialSha256"] = "b".repeat(64).into(),
                |b| b["boot"]["provenance"]["inputSha256"] = "b".repeat(64).into(),
            ];
            for edit in edits {
                let mut binding: Value = serde_json::from_slice(&original).unwrap();
                edit(&mut binding);
                fs::write(&path, serde_json::to_vec(&binding).unwrap()).unwrap();
                assert!(matches!(s.refuses(&s.selected), ImageError::Integrity));
            }
            fs::write(&path, &original).unwrap();
            assert!(open_selected(&mut s.source(&s.selected), &s.journal).is_ok());
        }
    }
}

#[test]
fn an_unreviewed_k3s_selection_does_not_open_a_retained_kind_image() {
    for target in TARGETS {
        let s = Scene::new(target, LocalEngine::Kind);
        let unlisted = Listed::new(&[(LocalEngine::Kind, &s.retained)]);
        assert!(matches!(
            s.refuses(&s.selected),
            ImageError::WorkspaceVersionUnsupported
        ));
        drop(unlisted);
        // Another K3s image is reviewed, but not this one.
        let _listed = Listed::new(&[
            (LocalEngine::Kind, &s.retained),
            (LocalEngine::K3s, &s.other_k3s()),
        ]);
        assert!(matches!(s.refuses(&s.selected), ImageError::Integrity));
    }
}

#[test]
fn only_a_listed_image_from_the_other_engine_is_retained() {
    for target in TARGETS {
        for engine in ENGINES {
            let s = Scene::new(target, engine);
            let listed = Listed::new(&[(other(engine), &s.selected)]);
            assert!(matches!(
                s.refuses(&s.selected),
                ImageError::WorkspaceVersionUnsupported
            ));
            drop(listed);
            let _listed = s.list(engine);
            // A profile of neither engine has no other engine to retain.
            let mut neither = s.selected.clone();
            neither.manifest.push(b' ');
            assert!(matches!(s.refuses(&neither), ImageError::Integrity));
        }
    }
}
