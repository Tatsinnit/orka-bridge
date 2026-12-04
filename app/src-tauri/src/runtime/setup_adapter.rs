//! Source preparation precedes Journal ownership; callers materialize under its target.

#[cfg(debug_assertions)]
pub async fn prepare_development_image(
    image: &crate::dev_image::VerifiedDevImage,
    closed: tokio::sync::watch::Receiver<bool>,
) -> Result<super::image_install::PreparedImage, super::image_types::ImageError> {
    cancelled(&closed)?;
    let image = image.try_clone().map_err(|_| ImageError::Integrity)?;
    blocking(move || {
        cancelled(&closed)?;
        let prepared = PreparedImage::from_development(image)?;
        cancelled(&closed)?;
        Ok(prepared)
    })
    .await
}
use super::{
    acquire::{acquire_healing, blocking, set_aside, ImageHttpClient},
    image_cache::{verification::cancelled, ImageCache},
    image_install::PreparedImage,
    image_types::*,
    manifest::resolve_image,
};
use tokio::sync::watch;

/// The pin and host facts come from native selection, never renderer input.
/// Backend-specific host checks belong to that native caller, before this operation.
pub async fn prepare_pinned_image(
    pin: &ImagePin,
    host: &HostTarget,
    cache: &ImageCache,
    client: &ImageHttpClient,
    closed: watch::Receiver<bool>,
    progress: impl Fn(ImageProgress) + Send + Sync,
) -> Result<PreparedImage, ImageError> {
    let (store, selected, stop) = (cache.clone(), pin.clone(), closed.clone());
    let raw = blocking(move || {
        cancelled(&stop)?;
        let raw = store.manifest(&selected)?;
        cancelled(&stop)?;
        Ok(raw)
    })
    .await;
    // A saved manifest that fails its pin is a damaged cache: set it aside and fetch it again.
    // That is this attempt's one refetch, so a damaged image after it is not fetched again.
    let healed = matches!(raw, Err(ImageError::Integrity));
    let raw = if healed {
        set_aside(cache, pin.manifest_sha256.clone(), &closed, &progress).await?;
        None
    } else {
        raw?
    };
    let raw = match raw {
        Some(raw) => raw,
        None => match client.manifest(closed.clone()).await {
            Err(ImageError::Integrity) if healed => return Err(ImageError::StillDamaged),
            result => result?,
        },
    };
    let (selected, host, stop) = (pin.clone(), host.clone(), closed.clone());
    let image = blocking(move || {
        cancelled(&stop)?;
        resolve_image(&selected, &raw, &host)
    })
    .await?;
    let verified =
        acquire_healing(&image, cache, client, closed.clone(), &progress, !healed).await?;
    blocking(move || {
        cancelled(&closed)?;
        PreparedImage::from_verified(verified)
    })
    .await
}
