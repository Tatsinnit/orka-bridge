//! Native-owned source selection. A catalog entry is a reviewed release input,
//! never a renderer URL or a development environment override.
use crate::runtime::image_types::*;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum LocalEngine {
    Kind,
    K3s,
}

const K3S_STATE: &str = "bridge-k3s-host-v1";

impl LocalEngine {
    fn matches(self, profile: &ReleaseImage) -> bool {
        if format!("{:x}", Sha256::digest(&profile.manifest)) != profile.pin.manifest_sha256 {
            return false;
        }
        let Ok(crate::runtime::manifest::Unique(m)) = serde_json::from_slice(&profile.manifest)
        else {
            return false;
        };
        let (platform, arch) = match profile.pin.target {
            ImageTarget::MacosArm64 => ("macos", "arm64"),
            ImageTarget::WindowsAmd64 => ("windows", "amd64"),
        };
        let components = &m["components"];
        let Some(tools) = components["tools"].as_array() else {
            return false;
        };
        if m["schemaVersion"] != "bridge-image/v2"
            || m["publicationReady"] != false
            || m["imageId"] != profile.image_id
            || m["stateCompatibilityId"] != profile.state_compatibility_id
            || m["target"]["platform"] != platform
            || m["target"]["architecture"] != arch
        {
            return false;
        }
        let tool = |name: &str| tools.iter().find(|row| row["name"] == name);
        if !tool("kind").is_some_and(|row| {
            row["version"] == components["kind"]["version"]
                && row["sha256"] == components["kind"]["sha256"]
        }) {
            return false;
        }
        match self {
            Self::Kind => {
                !profile.state_compatibility_id.starts_with("bridge-k3s-")
                    && tool("k3s").is_none()
                    && tool("k3s-airgap").is_none()
                    && components["kubernetes"]["version"]
                        .as_str()
                        .is_some_and(|v| !v.contains("+k3s"))
            }
            Self::K3s => {
                let Some(pins) = k3s_pins() else {
                    return false;
                };
                profile.state_compatibility_id == K3S_STATE
                    && k3s_components(components, arch, &pins)
            }
        }
    }
}

/// The checked-in policy pins no kmx build, so tests supply one on their own thread.
fn k3s_pins() -> Option<serde_json::Value> {
    #[cfg(test)]
    if let Some(pins) = retention_tests::pins() {
        return Some(pins);
    }
    let policy = include_bytes!("../../../images/guest/k3s-versions.json");
    let crate::runtime::manifest::Unique(pins) = serde_json::from_slice(policy).ok()?;
    Some(pins)
}

fn policy_digest(pins: &serde_json::Value) -> Option<String> {
    let base = include_bytes!("../../../images/guest/versions.json");
    let mut bound = serde_json::json!({
        "versionsSha256":format!("{:x}", Sha256::digest(base)), "k3s":pins
    });
    bound.sort_all_objects();
    let mut bytes = serde_json::to_vec(&bound).ok()?;
    bytes.push(b'\n');
    Some(format!("{:x}", Sha256::digest(bytes)))
}

fn k3s_components(c: &serde_json::Value, arch: &str, pins: &serde_json::Value) -> bool {
    let Some(tools) = c["tools"].as_array() else {
        return false;
    };
    let tool = |name: &str| tools.iter().find(|entry| entry["name"] == name);
    let Some(archive) = tool("k3s-airgap") else {
        return false;
    };
    let platform = &pins["platforms"][arch];
    let upstream = &platform["k3s-airgap"]["sha256"];
    let version = &pins["version"];
    let Ok(crate::runtime::manifest::Unique(base)) =
        serde_json::from_slice(include_bytes!("../../../images/guest/versions.json"))
    else {
        return false;
    };
    let Some(policy) = policy_digest(pins) else {
        return false;
    };
    if c["inputSchemaVersion"] != "bridge-guest-inputs/v2"
        || c["versionPolicySha256"] != policy
        || c["orka"]["mode"] != "source"
        || !base["orkaSource"].is_string()
        || c["orka"]["identity"] != base["orkaSource"]
        || !version.is_string()
        || c["kubernetes"]["version"] != *version
        || !platform["kindSha256"].is_string()
        || c["kind"]["sha256"] != platform["kindSha256"]
        || tool("kind-node-docker").is_some()
        || !tool("k3s").is_some_and(|row| {
            row["version"] == *version
                && row["sha256"].is_string()
                && row["sha256"] == platform["k3s"]["sha256"]
        })
        || !upstream.is_string()
        || archive["version"] != *version
        || !archive["sha256"].is_string()
    {
        return false;
    }
    let reduced = |key: &str| {
        let selected = &platform[key];
        selected["version"] == *version
            && selected["upstreamSha256"] == *upstream
            && selected["sha256"] == archive["sha256"]
    };
    let kmx = if archive["sha256"] == *upstream || reduced("localFour") {
        let selected = &base["sourceOfflineProfile"];
        if !selected["profileSha256"].is_string()
            || c["kmxProfileSha256"] != selected["profileSha256"]
            || !selected["chartSha256"].is_string()
            || c["orka"]["chartSha256"] != selected["chartSha256"]
            || !tool("orka-images").is_some_and(|row| {
                row["sha256"].is_string() && row["sha256"] == selected["artifactsSha256"]
            })
        {
            return false;
        }
        &pins["localKmx"][arch]
    } else if reduced("localThree") {
        let selected = &pins["prebound"];
        if selected["profile"] != "orka-3cb1f0df-local-single-node-prebound/v1"
            || !selected["profileSha256"].is_string()
            || c["kmxProfileSha256"] != selected["profileSha256"]
            || !selected["chartSha256"].is_string()
            || c["orka"]["chartSha256"] != selected["chartSha256"]
            || !tool("orka-images").is_some_and(|row| {
                row["sha256"].is_string() && row["sha256"] == selected["artifactsSha256"]
            })
        {
            return false;
        }
        &selected["kmx"][arch]
    } else {
        return false;
    };
    kmx["version"].is_string()
        && kmx["revision"].as_str().is_some_and(|r| {
            r.len() == 40
                && r.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        && kmx["revision"] != base["sourceOfflineProfile"]["kmxSourceCommit"]
        && kmx["sha256"].is_string()
        && kmx["sha256"] != platform["kindOnlyKmxSha256"]
        && tool("kmx")
            .is_some_and(|row| row["version"] == kmx["version"] && row["sha256"] == kmx["sha256"])
        && tool("kmx-offline-manifest").is_some_and(|row| row["version"] == kmx["version"])
}

pub(super) fn for_engine(target: ImageTarget, engine: LocalEngine) -> Option<ReleaseImage> {
    #[cfg(test)]
    let fixture = retention_tests::catalog(target, engine);
    #[cfg(not(test))]
    let fixture = None;
    let candidate = match engine {
        _ if fixture.is_some() => fixture,
        LocalEngine::Kind => kind_image(target),
        LocalEngine::K3s => None,
    }?;
    engine.matches(&candidate).then_some(candidate)
}

pub(super) fn shipping_image(target: ImageTarget) -> Option<ReleaseImage> {
    for_engine(target, LocalEngine::Kind)
}

#[derive(Clone)]
pub(crate) struct ReleaseImage {
    pub pin: ImagePin,
    // Keep the reviewed manifest in the app profile so cache-free reopen can
    // recheck authenticated host/app policy without network or new disk state.
    pub manifest: Vec<u8>,
    pub image_id: String,
    pub state_compatibility_id: String,
    pub predecessors: Vec<Predecessor>,
}
#[derive(Clone)]
pub(crate) struct Predecessor {
    pub source: Box<ReleaseImage>,
    pub app_releases: Vec<String>,
    pub target_manifests: Vec<String>,
}
impl ReleaseImage {
    /// The guest commit this image was built from, as its reviewed manifest names it.
    pub(crate) fn build_source_commit(&self) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(&self.manifest).ok()?;
        value["buildSourceCommit"].as_str().map(str::to_owned)
    }
    fn validate_installed(
        &self,
        image: &crate::runtime::image_install::InstalledImageSet,
        host: &HostTarget,
    ) -> Result<(), ImageError> {
        let current = self.validate_host(host)?;
        if image.identity().manifest_sha256 == self.pin.manifest_sha256 {
            return image.validate_pinned(&current);
        }
        for predecessor in &self.predecessors {
            if image.identity().manifest_sha256 != predecessor.source.pin.manifest_sha256 {
                continue;
            }
            let resolved = predecessor
                .source
                .validate_host(host)
                .map_err(|error| match error {
                    ImageError::Unsupported | ImageError::Incompatible(_) => {
                        ImageError::WorkspaceVersionUnsupported
                    }
                    other => other,
                })?;
            image.validate_pinned(&resolved)?;
            return Err(
                if !predecessor.app_releases.is_empty()
                    && predecessor
                        .target_manifests
                        .contains(&self.pin.manifest_sha256)
                {
                    ImageError::WorkspaceUpdateRequired
                } else {
                    ImageError::WorkspaceVersionUnsupported
                },
            );
        }
        Err(ImageError::WorkspaceVersionUnsupported)
    }
    #[cfg(any(
        test,
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    fn route_installed(
        &mut self,
        image: &crate::runtime::image_install::InstalledImageSet,
        host: &HostTarget,
    ) -> Result<(), ImageError> {
        if self.pin.manifest_sha256 != image.identity().manifest_sha256 {
            // An unreviewed selection must not open, even as the other engine's reviewed image.
            self.validate_host(host)?;
            let other = if LocalEngine::Kind.matches(self) {
                LocalEngine::K3s
            } else if LocalEngine::K3s.matches(self) {
                LocalEngine::Kind
            } else {
                return Err(ImageError::Integrity);
            };
            if let Some(retained) = for_engine(host.target, other)
                .filter(|p| p.pin.manifest_sha256 == image.identity().manifest_sha256)
            {
                retained.validate_installed(image, host)?;
                *self = retained;
                return Ok(());
            }
        }
        self.validate_installed(image, host)
    }

    pub(super) fn validate_host(&self, host: &HostTarget) -> Result<ResolvedImage, ImageError> {
        let resolved = crate::runtime::manifest::resolve_image(&self.pin, &self.manifest, host)?;
        self.validate(resolved.identity(), resolved.target())?;
        if !LocalEngine::Kind.matches(self) {
            let approved = for_engine(host.target, LocalEngine::K3s)
                .ok_or(ImageError::WorkspaceVersionUnsupported)?;
            if approved.pin.manifest_sha256 != self.pin.manifest_sha256 {
                return Err(ImageError::Integrity);
            }
        }
        Ok(resolved)
    }
    pub fn validate(
        &self,
        identity: &ImageIdentity,
        target: ImageTarget,
    ) -> Result<(), ImageError> {
        if identity.manifest_sha256 != self.pin.manifest_sha256
            || identity.image_id != self.image_id
            || identity.state_compatibility_id != self.state_compatibility_id
            || target != self.pin.target
        {
            return Err(ImageError::Integrity);
        }
        Ok(())
    }
}

/// The URLs stay fixed across the draft walks and app publication. Missing
/// public images are a download error, never a request for operator credentials.
fn kind_image(target: ImageTarget) -> Option<ReleaseImage> {
    let (manifest, digest) = match target {
        ImageTarget::MacosArm64 => (
            include_bytes!("../../../images/release/macos-arm64.json").as_slice(),
            "449fb36aed07e1db527ead8fb635c0d2f057d937de077ada26aea599062d1359",
        ),
        ImageTarget::WindowsAmd64 => (
            include_bytes!("../../../images/release/windows-amd64.json").as_slice(),
            "68fd262bd28a8005441cf36ed4400cca904cc07e88ff9de0b2b29765d890bf90",
        ),
    };
    let mut image = release_image(target, manifest, digest, "bridge-images-preview-3ba375ba")?;
    let source = match target {
        ImageTarget::MacosArm64 => {
            include_bytes!("../../../images/predecessors/v0.1.2/macos-arm64.json").as_slice()
        }
        ImageTarget::WindowsAmd64 => {
            include_bytes!("../../../images/predecessors/v0.1.2/windows-amd64.json").as_slice()
        }
    };
    let source_digest = match target {
        ImageTarget::MacosArm64 => {
            "f8c2d2b1423aa63b9f9b626eb428c944e5283277303872e47df655ee6064709e"
        }
        ImageTarget::WindowsAmd64 => {
            "be18ce4298a22b28bec2de5776288726bc5bd020c2dc9a62c360fc256a9718e9"
        }
    };
    image.predecessors.push(Predecessor {
        source: Box::new(release_image(
            target,
            source,
            source_digest,
            "bridge-images-preview-43e73491-r2",
        )?),
        app_releases: vec!["v0.1.2".into()],
        // The image-release owner registers exact qualified destination hashes.
        // Keeping source evidence is not permission to move to an arbitrary pin.
        target_manifests: vec![],
    });
    Some(image)
}
fn release_image(
    target: ImageTarget,
    manifest: &[u8],
    digest: &str,
    release: &str,
) -> Option<ReleaseImage> {
    let value: serde_json::Value = serde_json::from_slice(manifest).ok()?;
    let platform = match target {
        ImageTarget::MacosArm64 => "macos-arm64",
        ImageTarget::WindowsAmd64 => "windows-amd64",
    };
    let base = format!("https://github.com/orka-agents/orka-bridge/releases/download/{release}/");
    Some(ReleaseImage {
        pin: ImagePin {
            release_id: release.into(),
            manifest_url: format!("{base}manifest-{platform}.json"),
            manifest_sha256: digest.into(),
            accepted_schema_sha256:
                "80a867ef73ef29685f3d7e7d4d72365ca823cc9a56ce6e0ea9e1ee3e39b92d21".into(),
            target,
            asset_base: base,
            redirect_origins: vec!["https://release-assets.githubusercontent.com".into()],
            limits: TransferLimits {
                compressed_bytes: value["artifact"]["compressedBytes"].as_u64()?,
                disk_bytes: value["artifact"]["uncompressedBytes"].as_u64()?,
                kernel_bytes: value["directBoot"]["kernel"]["bytes"].as_u64()?,
                initrd_bytes: value["directBoot"]["initrd"]["bytes"].as_u64()?,
            },
        },
        manifest: manifest.to_vec(),
        image_id: value["imageId"].as_str()?.into(),
        state_compatibility_id: value["stateCompatibilityId"].as_str()?.into(),
        predecessors: vec![],
    })
}

// Shared upgrade code matches these variants even on targets where no local
// image source is constructed. Only supported native hosts and tests create them.
#[derive(Clone)]
pub(crate) enum ImageSource {
    #[cfg(debug_assertions)]
    #[cfg_attr(
        not(any(
            test,
            all(windows, target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        )),
        expect(dead_code)
    )]
    Development,
    #[cfg_attr(
        not(any(
            test,
            all(windows, target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        )),
        expect(dead_code)
    )]
    Pinned {
        profile: Box<ReleaseImage>,
        host: HostTarget,
    },
}
impl ImageSource {
    /// Reuse the authenticated predecessor policy, not its public refusal category alone.
    pub(crate) fn upgrade_eligibility(
        &self,
        journal: &crate::runtime::journal::Journal,
    ) -> Result<
        (ImageIdentity, Vec<String>, ImageIdentity, String),
        crate::runtime::types::RuntimeError,
    > {
        let (profile, host) = match self {
            Self::Pinned { profile, host } => (profile, host),
            #[cfg(debug_assertions)]
            Self::Development => return Err(ImageError::WorkspaceVersionUnsupported.into()),
        };
        let installed = crate::runtime::image_install::inspect_installed_image(
            &journal.image_target(self.compatibility())?,
        )?;
        match profile.validate_installed(&installed, host) {
            Err(ImageError::WorkspaceUpdateRequired) => {}
            Err(e) => return Err(e.into()),
            Ok(()) => return Err(ImageError::WorkspaceVersionUnsupported.into()),
        }
        let predecessor = profile
            .predecessors
            .iter()
            .find(|p| p.source.pin.manifest_sha256 == installed.identity().manifest_sha256)
            .ok_or(ImageError::WorkspaceVersionUnsupported)?;
        Ok((
            installed.identity().clone(),
            predecessor.app_releases.clone(),
            profile.validate_host(host)?.identity().clone(),
            host.app_version.clone(),
        ))
    }
    pub fn compatibility(&self) -> &str {
        match self {
            #[cfg(debug_assertions)]
            Self::Development => crate::dev_image::STATE_COMPATIBILITY_ID,
            Self::Pinned { profile, .. } => &profile.state_compatibility_id,
        }
    }
    /// Conservative space before cache verification: factory cache plus fresh
    /// private files and state, using the authenticated manifest, not pin limits.
    pub(crate) fn additional_space_bound(&self) -> Result<u64, ImageError> {
        let (profile, host) = match self {
            Self::Pinned { profile, host } => (profile, host),
            #[cfg(debug_assertions)]
            Self::Development => return Err(ImageError::WorkspaceVersionUnsupported),
        };
        let image = profile.validate_host(host)?;
        let boot = image
            .assets()
            .iter()
            .filter(|asset| {
                !matches!(
                    asset.role(),
                    crate::runtime::image_types::ImageAssetRole::Chunk(_)
                )
            })
            .try_fold(0u64, |n, asset| {
                n.checked_add(asset.bytes()).ok_or(ImageError::NoSpace)
            })?;
        image
            .disk_bytes()
            .checked_mul(2)
            .and_then(|n| boot.checked_mul(2).and_then(|boot| n.checked_add(boot)))
            .and_then(|n| n.checked_add(image.compressed_bytes()))
            .and_then(|n| n.checked_add(bridge_runtime_protocol::STATE_BYTES))
            .ok_or(ImageError::NoSpace)
    }
    #[cfg(any(
        test,
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    pub fn validate(
        &self,
        identity: &ImageIdentity,
        target: ImageTarget,
    ) -> Result<(), ImageError> {
        match self {
            #[cfg(debug_assertions)]
            Self::Development => Ok(()),
            Self::Pinned { profile, .. } => profile.validate(identity, target),
        }
    }
}

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn select_source(
    development: bool,
    override_present: bool,
    installed: bool,
    release: Option<(ReleaseImage, HostTarget)>,
) -> Option<ImageSource> {
    #[cfg(debug_assertions)]
    if development && (override_present || (installed && release.is_none())) {
        return Some(ImageSource::Development);
    }
    let _ = (development, override_present, installed);
    release.map(|(profile, host)| ImageSource::Pinned {
        profile: Box::new(profile),
        host,
    })
}

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn open_selected(
    source: &mut ImageSource,
    journal: &crate::runtime::journal::Journal,
) -> Result<
    std::sync::Arc<crate::runtime::image_install::InstalledImageSet>,
    crate::runtime::types::RuntimeError,
> {
    use crate::runtime::image_install::inspect_installed_image;
    #[cfg(debug_assertions)]
    use crate::runtime::image_install::open_installed_image;
    let target = journal.image_target(source.compatibility())?;
    let opened = match source {
        ImageSource::Pinned { .. } => inspect_installed_image(&target),
        #[cfg(debug_assertions)]
        ImageSource::Development => open_installed_image(&target),
    };
    #[cfg(debug_assertions)]
    if matches!(source, ImageSource::Pinned { .. })
        && (matches!(opened, Err(ImageError::RetainedImage))
            || opened.as_ref().is_ok_and(|image| {
                image.identity().state_compatibility_id == crate::dev_image::STATE_COMPATIBILITY_ID
                    && matches!(source, ImageSource::Pinned { profile, .. }
                        if image.identity().manifest_sha256 != profile.pin.manifest_sha256)
            }))
    {
        // Preserve debug reopen through the verified development binding, even
        // when release and development share a state ID but not a manifest hash.
        // This branch is absent from release builds.
        if let Ok(image) =
            open_installed_image(&journal.image_target(crate::dev_image::STATE_COMPATIBILITY_ID)?)
        {
            let engineering = match image.target() {
                ImageTarget::MacosArm64 => "engineering-macos-arm64",
                ImageTarget::WindowsAmd64 => "engineering-windows-amd64",
            };
            if image.identity().image_id == engineering {
                *source = ImageSource::Development;
                return Ok(std::sync::Arc::new(image));
            }
        }
    }
    let image = opened?;
    match source {
        ImageSource::Pinned { profile, host } => profile.route_installed(&image, host)?,
        #[cfg(debug_assertions)]
        ImageSource::Development => {}
    }
    Ok(std::sync::Arc::new(image))
}

/// This helper never owns a backend. The factory keeps the original Journal
/// across preparation retries and transfers it only at the native launch boundary.
#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[allow(clippy::too_many_arguments)] // Keep the source, paths and retained owner explicit.
pub(super) fn prepare_installation(
    source: &ImageSource,
    root: &std::path::Path,
    cache_path: &std::path::Path,
    custody: &mut crate::runtime::journal::JournalCustody,
    closed: tokio::sync::watch::Receiver<bool>,
    progress: impl Fn(crate::local_vm::LocalProgress) + Send + Sync,
    create: impl FnOnce()
        -> Result<crate::runtime::journal::Journal, crate::runtime::types::RuntimeError>,
    runtime: &tokio::runtime::Handle,
) -> Result<
    std::sync::Arc<crate::runtime::image_install::InstalledImageSet>,
    crate::runtime::types::RuntimeError,
> {
    use crate::{
        local_vm::{LocalProgress, LocalVmStatus},
        runtime::{acquire::ImageHttpClient, image_cache::ImageCache, types::RuntimeError},
    };
    if *closed.borrow() {
        return Err(RuntimeError::Closed);
    }
    let verifying = || progress(LocalProgress::Image(ImageProgress::Verifying));
    let mut source = source.clone();
    let existing = if let Some(journal) = &custody.0 {
        verifying();
        match open_selected(&mut source, journal) {
            Ok(image) => Some(image),
            Err(RuntimeError::Image(ImageError::RetainedImage)) => None,
            Err(error) => return Err(error),
        }
    } else {
        // A missing or malformed saved record fails before verification has begun.
        match super::reopen(root, &mut source, verifying)? {
            Some((journal, image)) => {
                custody.0 = Some(journal);
                Some(image)
            }
            None => {
                verifying();
                None
            }
        }
    };
    let resolved = match &source {
        #[cfg(debug_assertions)]
        ImageSource::Development => None,
        ImageSource::Pinned { profile, host } => Some(profile.validate_host(host)?),
    };
    if let Some(image) = existing {
        source.validate(image.identity(), image.target())?;
        if let Some(resolved) = &resolved {
            image.validate_pinned(resolved)?;
        }
        return Ok(image);
    }
    let prepared = match &source {
        #[cfg(debug_assertions)]
        ImageSource::Development => {
            let image = crate::dev_image::from_environment_cancellable(&closed)
                .map_err(|_| {
                    if *closed.borrow() {
                        RuntimeError::Closed
                    } else {
                        RuntimeError::Unavailable
                    }
                })?
                .ok_or(RuntimeError::Unavailable)?;
            runtime.block_on(crate::runtime::setup_adapter::prepare_development_image(
                &image,
                closed.clone(),
            ))?
        }
        ImageSource::Pinned { profile, host } => {
            std::fs::create_dir_all(cache_path.parent().ok_or(RuntimeError::Unavailable)?)?;
            let cache = ImageCache::open(cache_path)?;
            let client = ImageHttpClient::new(&profile.pin)?;
            runtime.block_on(crate::runtime::setup_adapter::prepare_pinned_image(
                &profile.pin,
                host,
                &cache,
                &client,
                closed.clone(),
                |event| progress(LocalProgress::Image(event)),
            ))?
        }
    };
    source.validate(prepared.identity(), prepared.target())?;
    if *closed.borrow() {
        return Err(RuntimeError::Closed);
    }
    if custody.0.is_none() {
        custody.0 = Some(create()?);
    }
    progress(LocalProgress::Status(LocalVmStatus::Installing));
    let journal = custody.0.as_ref().ok_or(RuntimeError::Unavailable)?;
    let image = runtime.block_on(prepared.materialize(
        &journal.image_target(source.compatibility())?,
        closed,
        |event| progress(LocalProgress::Image(event)),
    ))?;
    if let Some(resolved) = &resolved {
        image.validate_pinned(resolved)?;
    }
    Ok(std::sync::Arc::new(image))
}

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn checked_host_version(value: &str) -> Result<String, ImageError> {
    let value = value.strip_suffix('\0').unwrap_or(value);
    let parts: Vec<_> = value.split('.').collect();
    if !(2..=3).contains(&parts.len())
        || parts.iter().any(|part| {
            part.is_empty()
                || !part.bytes().all(|byte| byte.is_ascii_digit())
                || part.parse::<u32>().is_err()
        })
    {
        return Err(ImageError::Unsupported);
    }
    Ok(value.into())
}

#[cfg(any(
    test,
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) fn native_host_target(target: ImageTarget) -> Result<HostTarget, ImageError> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    let version = {
        use windows_sys::{
            Wdk::System::SystemServices::RtlGetVersion,
            Win32::System::SystemInformation::OSVERSIONINFOW,
        };
        if target != ImageTarget::WindowsAmd64 {
            return Err(ImageError::Unsupported);
        }
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // Unlike compatibility-manifest version APIs, this reports the host OS.
        if unsafe { RtlGetVersion(&mut info) } != 0 {
            return Err(ImageError::Unsupported);
        }
        format!(
            "{}.{}.{}",
            info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
        )
    };
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let version = {
        if target != ImageTarget::MacosArm64 {
            return Err(ImageError::Unsupported);
        }
        let mut bytes = [0u8; 64];
        let mut size = bytes.len();
        // The product version, not Darwin's kernel version. Bounded and read-only.
        if unsafe {
            libc::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                bytes.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || size == 0
            || size > bytes.len()
            || bytes[size - 1] != 0
        {
            return Err(ImageError::Unsupported);
        }
        std::str::from_utf8(&bytes[..size])
            .map_err(|_| ImageError::Unsupported)?
            .to_owned()
    };
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    return Ok(HostTarget {
        target,
        host_version: checked_host_version(&version)?,
        app_version: env!("CARGO_PKG_VERSION").into(),
    });
    #[cfg(not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        let _ = target;
        Err(ImageError::Unsupported)
    }
}

#[cfg(test)]
#[path = "local_vm_image_retention_tests.rs"]
mod retention_tests;

#[cfg(test)]
mod engine_catalog_tests {
    use super::*;
    use serde_json::{json, Value};

    fn edit(profile: &ReleaseImage, change: impl FnOnce(&mut Value)) -> ReleaseImage {
        let mut profile = profile.clone();
        let mut data: Value = serde_json::from_slice(&profile.manifest).unwrap();
        change(&mut data);
        profile.state_compatibility_id = data["stateCompatibilityId"].as_str().unwrap().into();
        profile.manifest = serde_json::to_vec(&data).unwrap();
        profile.pin.manifest_sha256 = format!("{:x}", Sha256::digest(&profile.manifest));
        profile
    }

    #[test]
    fn only_reviewed_kind_is_selectable_for_both_hosts() {
        for target in [ImageTarget::WindowsAmd64, ImageTarget::MacosArm64] {
            let selected = for_engine(target, LocalEngine::Kind).unwrap();
            assert_eq!(
                shipping_image(target).unwrap().pin.manifest_sha256,
                selected.pin.manifest_sha256
            );
            assert_eq!(selected.state_compatibility_id, "engineering-3ba375ba");
            assert!(LocalEngine::Kind.matches(&selected));
            assert!(!LocalEngine::K3s.matches(&selected));
            assert!(for_engine(target, LocalEngine::K3s).is_none());
            let mut altered = selected.clone();
            altered.manifest.push(b' ');
            assert!(!LocalEngine::Kind.matches(&altered));
            altered = selected;
            altered.pin.target = match target {
                ImageTarget::WindowsAmd64 => ImageTarget::MacosArm64,
                ImageTarget::MacosArm64 => ImageTarget::WindowsAmd64,
            };
            assert!(!LocalEngine::Kind.matches(&altered));
        }
    }

    #[test]
    fn engine_names_are_closed_and_do_not_accept_image_locations() {
        assert_eq!(
            serde_json::from_str::<LocalEngine>(r#""kind""#).unwrap(),
            LocalEngine::Kind
        );
        assert_eq!(
            serde_json::from_str::<LocalEngine>(r#""k3s""#).unwrap(),
            LocalEngine::K3s
        );
        for invalid in [
            r#""k3s-host""#,
            r#""development""#,
            r#""file:///tmp/test""#,
            r#"{"url":"custom"}"#,
        ] {
            assert!(serde_json::from_str::<LocalEngine>(invalid).is_err());
        }
    }

    #[test]
    fn k3s_shape_is_neither_a_release_pin_nor_a_kind_workspace() {
        let pins: Value =
            serde_json::from_slice(include_bytes!("../../../images/guest/k3s-versions.json"))
                .unwrap();
        for (target, arch) in [
            (ImageTarget::WindowsAmd64, "amd64"),
            (ImageTarget::MacosArm64, "arm64"),
        ] {
            let selected = shipping_image(target).unwrap();
            let host = HostTarget {
                target,
                host_version: "14.0".into(),
                app_version: "1.0.0".into(),
            };
            let state_only = edit(&selected, |m| m["stateCompatibilityId"] = K3S_STATE.into());
            assert!(!LocalEngine::Kind.matches(&state_only));
            assert!(!LocalEngine::K3s.matches(&state_only));
            assert!(state_only.validate_host(&host).is_err());
            let trial = edit(&state_only, |m| {
                let c = &mut m["components"];
                c["kubernetes"]["version"] = pins["version"].clone();
                let tools = c["tools"].as_array_mut().unwrap();
                for name in ["k3s", "k3s-airgap"] {
                    tools.push(json!({"name":name,"version":pins["version"],"sha256":pins["platforms"][arch][name]["sha256"]}));
                }
                tools.sort_by_key(|t| t["name"].as_str().unwrap().to_owned());
            });
            assert!(!LocalEngine::K3s.matches(&trial));
            assert!(!LocalEngine::Kind.matches(&trial));
            assert!(matches!(
                trial.validate_host(&host),
                Err(ImageError::WorkspaceVersionUnsupported)
            ));
            for name in ["k3s", "k3s-airgap"] {
                let wrong = edit(&trial, |m| {
                    let row = m["components"]["tools"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|t| t["name"] == name)
                        .unwrap();
                    row["sha256"] = "c".repeat(64).into();
                });
                assert!(!LocalEngine::K3s.matches(&wrong));
                assert!(!LocalEngine::Kind.matches(&wrong));
            }
            let aliased = edit(&trial, |m| {
                m["stateCompatibilityId"] = selected.state_compatibility_id.clone().into()
            });
            assert!(!LocalEngine::Kind.matches(&aliased));
            assert!(!LocalEngine::K3s.matches(&aliased));
        }
    }
    #[test]
    fn reduced_profiles_bind_airgap_and_kmx_to_the_same_platform() {
        for arch in ["amd64", "arm64"] {
            let mut pins: Value =
                serde_json::from_slice(include_bytes!("../../../images/guest/k3s-versions.json"))
                    .unwrap();
            let kmx = json!({"version":"v1","revision":"3".repeat(40),"sha256":"b".repeat(64)});
            pins["prebound"] = json!({
                "profile":"orka-3cb1f0df-local-single-node-prebound/v1",
                "profileSha256":"c".repeat(64),"chartSha256":"d".repeat(64),
                "artifactsSha256":"e".repeat(64), "kmx":{arch:&kmx}
            });
            let platform = &pins["platforms"][arch];
            let mut c = json!({
              "inputSchemaVersion":"bridge-guest-inputs/v2",
              "versionPolicySha256":policy_digest(&pins).unwrap(),
              "kubernetes":{"version":pins["version"]},
              "kind":{"sha256":platform["kindSha256"]},
              "orka":{"mode":"source","identity":"3cb1f0df36705af9ff81cb8b4e8a0f8d36ee6eea","chartSha256":"d".repeat(64)},
              "kmxProfileSha256":"c".repeat(64),
              "tools":[
                {"name":"k3s","sha256":platform["k3s"]["sha256"],"version":pins["version"]},
                {"name":"k3s-airgap","sha256":platform["localThree"]["sha256"],"version":pins["version"]},
                {"name":"kmx","sha256":kmx["sha256"],"version":kmx["version"]},
                {"name":"kmx-offline-manifest","version":kmx["version"]},
                {"name":"orka-images","sha256":"e".repeat(64)}
              ]
            });
            assert!(k3s_components(&c, arch, &pins));
            for field in [
                "/kmxProfileSha256",
                "/versionPolicySha256",
                "/orka/chartSha256",
                "/orka/identity",
                "/tools/1/sha256",
                "/tools/2/sha256",
                "/tools/3/version",
                "/tools/4/sha256",
            ] {
                let mut changed = c.clone();
                *changed.pointer_mut(field).unwrap() = json!("0".repeat(64));
                assert!(!k3s_components(&changed, arch, &pins), "{field}");
            }
            let foreign = if arch == "arm64" { "amd64" } else { "arm64" };
            assert!(!k3s_components(&c, foreign, &pins));
            for key in ["k3s-airgap", "localFour"] {
                c["tools"][1]["sha256"] = pins["platforms"][arch][key]["sha256"].clone();
                assert!(!k3s_components(&c, arch, &pins));
                let mut stock = pins.clone();
                stock["localKmx"][arch] = kmx.clone();
                let mut stock_components = c.clone();
                stock_components["versionPolicySha256"] = policy_digest(&stock).unwrap().into();
                assert!(
                    !k3s_components(&stock_components, arch, &stock),
                    "{key}: prebound profile on a source-offline selection"
                );
                let base: Value =
                    serde_json::from_slice(include_bytes!("../../../images/guest/versions.json"))
                        .unwrap();
                let source = &base["sourceOfflineProfile"];
                stock_components["kmxProfileSha256"] = source["profileSha256"].clone();
                stock_components["orka"]["chartSha256"] = source["chartSha256"].clone();
                stock_components["tools"][4]["sha256"] = source["artifactsSha256"].clone();
                assert!(k3s_components(&stock_components, arch, &stock));
                for field in ["/kmxProfileSha256", "/orka/chartSha256", "/tools/4/sha256"] {
                    let mut changed = stock_components.clone();
                    *changed.pointer_mut(field).unwrap() = json!("0".repeat(64));
                    assert!(!k3s_components(&changed, arch, &stock), "{key}: {field}");
                }
            }
        }
    }
}
