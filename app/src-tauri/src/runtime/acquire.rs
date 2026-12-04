use super::image_types::{ImageError, ImagePin};
use reqwest::{Client, Url};
use std::time::Duration;

/// How a transfer ended without an error.
#[derive(Debug, PartialEq, Eq)]
enum Transferred {
    Done,
    /// The server would not continue a partial download; nothing was written.
    Restart,
}
pub struct ImageHttpClient {
    client: Client,
    pin: ImagePin,
    origins: Vec<String>,
}
fn secure_url(value: &str) -> Result<Url, ImageError> {
    let url = Url::parse(value).map_err(|_| ImageError::Invalid("image URL"))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ImageError::Invalid("image URL policy"));
    }
    let host = url
        .host_str()
        .ok_or(ImageError::Invalid("image host"))?
        .trim_end_matches('.');
    let loopback = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| {
        ip.is_loopback() || matches!(ip, std::net::IpAddr::V6(v) if v.to_ipv4_mapped().is_some_and(|v| v.is_loopback()))
    });
    if loopback || host == "localhost" || host.ends_with(".localhost") {
        return Err(ImageError::Invalid("loopback image origin"));
    }
    Ok(url)
}
fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .tls_backend_native()
        .https_only(true)
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
}
impl ImageHttpClient {
    pub async fn manifest(
        &self,
        closed: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Vec<u8>, ImageError> {
        let mut bytes = Vec::new();
        self.transfer(
            &self.pin.manifest_url,
            &mut bytes,
            8 * 1024 * 1024,
            (None, &self.pin.manifest_sha256),
            closed,
            |_| {},
        )
        .await?;
        Ok(bytes)
    }
    async fn transfer<W: tokio::io::AsyncWrite + Unpin + Send>(
        &self,
        url: &str,
        output: &mut W,
        maximum: u64,
        expected: (Option<u64>, &str),
        closed: tokio::sync::watch::Receiver<bool>,
        progress: impl Fn(u64) + Send + Sync,
    ) -> Result<(), ImageError> {
        match self
            .transfer_from(url, output, maximum, expected, None, closed, progress)
            .await?
        {
            Transferred::Done => Ok(()),
            Transferred::Restart => Err(ImageError::Network("image status")),
        }
    }
    /// Downloads `url` into `output`. With `from`, `output` already holds that many bytes, whose
    /// running hash is given, and the request asks for the rest with `Range`. Only a 206 whose
    /// `Content-Range` is exactly that remainder of the pinned length continues it; a 200, a 416
    /// or any other mismatch returns `Restart` before anything is written, so the caller starts
    /// the asset again from its first byte. Every hop passes the same origin policy, and the
    /// whole asset must still match its pinned length and SHA-256.
    #[allow(clippy::too_many_arguments)] // The resume point stays explicit beside the pin bounds.
    async fn transfer_from<W: tokio::io::AsyncWrite + Unpin + Send>(
        &self,
        url: &str,
        output: &mut W,
        maximum: u64,
        expected: (Option<u64>, &str),
        from: Option<(u64, sha2::Sha256)>,
        mut closed: tokio::sync::watch::Receiver<bool>,
        progress: impl Fn(u64) + Send + Sync,
    ) -> Result<Transferred, ImageError> {
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncWriteExt;
        let cancelled = async |closed: &mut tokio::sync::watch::Receiver<bool>| loop {
            if *closed.borrow() || closed.changed().await.is_err() {
                break;
            }
        };
        let io_error = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::StorageFull {
                ImageError::NoSpace
            } else {
                ImageError::Storage(e.kind())
            }
        };
        let mut url = secure_url(url)?;
        for hop in 0..=5 {
            if !self.origins.contains(&url.origin().ascii_serialization()) {
                return Err(ImageError::Invalid("image redirect origin"));
            }
            let mut request = self
                .client
                .get(url.clone())
                .header(reqwest::header::ACCEPT_ENCODING, "identity");
            if let Some((offset, _)) = &from {
                request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
            }
            let response = tokio::select! {
                biased;
                _ = cancelled(&mut closed) => return Err(ImageError::Cancelled),
                result = request.send() =>
                    result.map_err(|_| ImageError::Network("image request"))?,
            };
            if response.status().is_redirection() {
                if hop == 5 {
                    return Err(ImageError::Network("image redirect limit"));
                }
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(ImageError::Network("image redirect location"))?;
                url = secure_url(
                    url.join(location)
                        .map_err(|_| ImageError::Invalid("image redirect URL"))?
                        .as_str(),
                )?;
                continue;
            }
            let resumed = match (&from, response.status()) {
                (None, reqwest::StatusCode::OK) => None,
                (Some(_), reqwest::StatusCode::OK | reqwest::StatusCode::RANGE_NOT_SATISFIABLE) => {
                    return Ok(Transferred::Restart)
                }
                (Some((offset, hash)), reqwest::StatusCode::PARTIAL_CONTENT) => {
                    let Some(length) = expected.0.filter(|n| offset < n && *n <= maximum) else {
                        return Ok(Transferred::Restart);
                    };
                    let wanted = format!("bytes {offset}-{}/{length}", length - 1);
                    let mut ranges = response
                        .headers()
                        .get_all(reqwest::header::CONTENT_RANGE)
                        .iter();
                    let exact = ranges
                        .next()
                        .is_some_and(|v| v.as_bytes() == wanted.as_bytes())
                        && ranges.next().is_none();
                    if !exact
                        || response
                            .content_length()
                            .is_some_and(|n| n != length - offset)
                    {
                        return Ok(Transferred::Restart);
                    }
                    Some((*offset, hash.clone()))
                }
                _ => return Err(ImageError::Network("image status")),
            };
            if response
                .headers()
                .get_all(reqwest::header::CONTENT_ENCODING)
                .iter()
                .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            {
                return Err(ImageError::Integrity);
            }
            if let Some(length) = response.content_length().filter(|_| resumed.is_none()) {
                if length > maximum {
                    return Err(ImageError::LimitExceeded);
                }
                if expected.0.is_some_and(|wanted| length != wanted) {
                    return Err(ImageError::Integrity);
                }
            }
            let mut response = response;
            let (mut bytes, mut hash) = resumed.unwrap_or_else(|| (0, Sha256::new()));
            loop {
                let chunk = tokio::select! {
                    biased;
                    _ = cancelled(&mut closed) => return Err(ImageError::Cancelled),
                    result = response.chunk() => result.map_err(|_| ImageError::Network("image body"))?,
                };
                let Some(chunk) = chunk else { break };
                bytes = bytes
                    .checked_add(chunk.len() as u64)
                    .filter(|n| *n <= maximum)
                    .ok_or(ImageError::LimitExceeded)?;
                tokio::select! {
                    biased;
                    _ = cancelled(&mut closed) => return Err(ImageError::Cancelled),
                    result = output.write_all(&chunk) => result.map_err(io_error)?,
                }
                hash.update(&chunk);
                progress(bytes);
            }
            if *closed.borrow() || closed.has_changed().is_err() {
                return Err(ImageError::Cancelled);
            }
            if expected.0.is_some_and(|n| n != bytes)
                || format!("{:x}", hash.finalize()) != expected.1
            {
                return Err(ImageError::Integrity);
            }
            output.flush().await.map_err(io_error)?;
            return Ok(Transferred::Done);
        }
        unreachable!("bounded redirect loop returns on its final hop")
    }
    pub fn new(pin: &ImagePin) -> Result<Self, ImageError> {
        let manifest = secure_url(&pin.manifest_url)?;
        let base = secure_url(&pin.asset_base)?;
        if !base.path().ends_with('/') || base.query().is_some() {
            return Err(ImageError::Invalid("asset base"));
        }
        let mut origins = vec![
            manifest.origin().ascii_serialization(),
            base.origin().ascii_serialization(),
        ];
        for origin in &pin.redirect_origins {
            let url = secure_url(origin)?;
            if url.path() != "/" || url.query().is_some() {
                return Err(ImageError::Invalid("redirect origin"));
            }
            origins.push(url.origin().ascii_serialization());
        }
        let client = client_builder()
            .build()
            .map_err(|_| ImageError::Unsupported)?;
        Ok(Self {
            client,
            pin: pin.clone(),
            origins,
        })
    }
}

type Decoder = std::sync::mpsc::SyncSender<Vec<u8>>;
struct AssetWriter {
    file: std::sync::Arc<std::fs::File>,
    owner: std::sync::Arc<super::image_cache::CacheTransaction>,
    decoder: Option<Decoder>,
    pending: Option<tokio::task::JoinHandle<std::io::Result<usize>>>,
}
fn asset_writer(
    file: std::fs::File,
    owner: std::sync::Arc<super::image_cache::CacheTransaction>,
    decoder: Option<Decoder>,
) -> AssetWriter {
    AssetWriter {
        file: std::sync::Arc::new(file),
        owner,
        decoder,
        pending: None,
    }
}
/// Chunk bytes as they are written; the last sender dropping ends the stream.
struct Received {
    receive: std::sync::mpsc::Receiver<Vec<u8>>,
    bytes: Vec<u8>,
    offset: usize,
}
impl std::io::Read for Received {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.offset == self.bytes.len() {
            let Ok(bytes) = self.receive.recv() else {
                return Ok(0);
            };
            (self.bytes, self.offset) = (bytes, 0);
        }
        let n = buffer.len().min(self.bytes.len() - self.offset);
        buffer[..n].copy_from_slice(&self.bytes[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}
impl tokio::io::AsyncWrite for AssetWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        use std::{future::Future, io::Write, task::Poll};
        if self.pending.is_none() {
            if bytes.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let (file, owner, mut bytes) = (self.file.clone(), self.owner.clone(), bytes.to_vec());
            let decoder = self.decoder.clone();
            // The actual I/O job owns the pin even if the caller drops its future.
            self.pending = Some(tokio::task::spawn_blocking(move || {
                let _owner = owner;
                let n = (&*file).write(&bytes)?;
                bytes.truncate(n);
                // A full queue holds the download back until the decoder catches up.
                match decoder {
                    Some(decoder) if n > 0 => decoder
                        .send(bytes)
                        .map(|_| n)
                        .map_err(|_| std::io::ErrorKind::BrokenPipe.into()),
                    _ => Ok(n),
                }
            }));
        }
        match std::pin::Pin::new(self.pending.as_mut().unwrap()).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => {
                self.pending = None;
                Poll::Ready(
                    result.unwrap_or_else(|_| Err(std::io::Error::other("image writer stopped"))),
                )
            }
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        // std::fs::File is unbuffered; wait for any outstanding blocking write.
        self.poll_write(cx, &[]).map(|result| result.map(|_| ()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ImageError> + Send + 'static,
) -> Result<T, ImageError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ImageError::Storage(std::io::ErrorKind::Other))?
}
/// Acquires the pinned image, healing a damaged cache once: when the saved download for this
/// manifest fails verification, it is set aside and downloaded again. If the fresh copy also fails
/// verification, acquisition stops with `StillDamaged` rather than trying again on its own.
pub async fn acquire_image(
    image: &super::image_types::ResolvedImage,
    cache: &super::image_cache::ImageCache,
    client: &ImageHttpClient,
    closed: tokio::sync::watch::Receiver<bool>,
    progress: impl Fn(super::image_types::ImageProgress) + Send + Sync,
) -> Result<super::image_types::VerifiedImageSet, ImageError> {
    acquire_healing(image, cache, client, closed, &progress, true).await
}
/// `may_heal` is false when this launch attempt already set the cache aside.
pub(crate) async fn acquire_healing(
    image: &super::image_types::ResolvedImage,
    cache: &super::image_cache::ImageCache,
    client: &ImageHttpClient,
    closed: tokio::sync::watch::Receiver<bool>,
    progress: &(impl Fn(super::image_types::ImageProgress) + Send + Sync),
    may_heal: bool,
) -> Result<super::image_types::VerifiedImageSet, ImageError> {
    let downloaded = std::sync::atomic::AtomicBool::new(false);
    let first = acquire_once(image, cache, client, closed.clone(), progress, &downloaded).await;
    // A download the server sent wrong is not a damaged cache: setting the cache aside would not help.
    let damaged = matches!(first, Err(ImageError::Integrity))
        && !downloaded.load(std::sync::atomic::Ordering::Acquire);
    if !damaged {
        return first;
    }
    if !may_heal {
        return Err(ImageError::StillDamaged);
    }
    set_aside(
        cache,
        image.identity().manifest_sha256.clone(),
        &closed,
        progress,
    )
    .await?;
    let downloaded = std::sync::atomic::AtomicBool::new(false);
    match acquire_once(image, cache, client, closed, progress, &downloaded).await {
        Err(ImageError::Integrity) => Err(ImageError::StillDamaged),
        result => result,
    }
}
/// Reports the refetch, then moves the damaged manifest directory aside. A refusal leaves the
/// damaged cache in place and reports it as it was found.
pub(crate) async fn set_aside(
    cache: &super::image_cache::ImageCache,
    manifest_sha256: String,
    closed: &tokio::sync::watch::Receiver<bool>,
    progress: &(impl Fn(super::image_types::ImageProgress) + Send + Sync),
) -> Result<(), ImageError> {
    let (store, stop) = (cache.clone(), closed.clone());
    blocking(move || {
        super::image_cache::verification::cancelled(&stop)?;
        store.set_aside(&manifest_sha256)
    })
    .await
    .map_err(|error| match error {
        ImageError::Cancelled => error,
        _ => ImageError::Integrity,
    })?;
    progress(super::image_types::ImageProgress::Refetching);
    Ok(())
}
/// Marks an integrity failure of data this attempt downloaded as the server's, not the cache's.
fn served(
    error: ImageError,
    fetched: bool,
    downloaded: &std::sync::atomic::AtomicBool,
) -> ImageError {
    if fetched && error == ImageError::Integrity {
        downloaded.store(true, std::sync::atomic::Ordering::Release);
    }
    error
}
/// Download progress at most this often, besides every asset boundary.
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);
async fn acquire_once(
    image: &super::image_types::ResolvedImage,
    cache: &super::image_cache::ImageCache,
    client: &ImageHttpClient,
    closed: tokio::sync::watch::Receiver<bool>,
    progress: &(impl Fn(super::image_types::ImageProgress) + Send + Sync),
    downloaded: &std::sync::atomic::AtomicBool,
) -> Result<super::image_types::VerifiedImageSet, ImageError> {
    use super::image_types::ImageProgress;
    if client.pin.manifest_sha256 != image.identity().manifest_sha256 {
        return Err(ImageError::Invalid("image client pin"));
    }
    let total = image.assets().iter().try_fold(0u64, |n, a| {
        n.checked_add(a.bytes()).ok_or(ImageError::LimitExceeded)
    })?;
    progress(ImageProgress::Verifying);
    let mut reconciled = false;
    let tx = loop {
        let (store, descriptor, stop) = (cache.clone(), image.clone(), closed.clone());
        if let Some(set) =
            blocking(move || store.verified_checked(&descriptor, Some(&stop))).await?
        {
            progress(ImageProgress::Download {
                bytes: total,
                total,
            });
            progress(ImageProgress::Verified);
            return Ok(set);
        }
        let (store, descriptor, stop) = (cache.clone(), image.clone(), closed.clone());
        match blocking(move || {
            super::image_cache::verification::cancelled(&stop)?;
            store.begin(&descriptor)
        })
        .await
        {
            Ok(owner) => break std::sync::Arc::new(owner.with_cancellation(closed.clone())),
            // Another owner may commit between the optimistic read and try_lock.
            Err(ImageError::RetainedImage) if !reconciled => reconciled = true,
            Err(error) => return Err(error),
        }
    };
    // The disk decodes from chunks as they land, so it is ready when the download ends.
    let owner = tx.clone();
    let (mut decoder, decoding) = if blocking(move || owner.needs_disk()).await? {
        let (decoder, receive) = std::sync::mpsc::sync_channel(16);
        let (owner, stop) = (tx.clone(), closed.clone());
        let source = Received {
            receive,
            bytes: Vec::new(),
            offset: 0,
        };
        // Its own thread: it waits on writes that need the blocking pool.
        let (done, job) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let decoded = owner.decode(source, &stop);
            // Release the cache before the result, so a returned acquisition owns nothing.
            drop(owner);
            done.send(decoded)
        });
        (Some(decoder), Some(job))
    } else {
        (None, None)
    };
    // A chunk restarted after the decoder saw part of it leaves the stream unusable: the decoder
    // is dropped and `commit` decodes the disk from the finished chunks instead.
    let mut abandoned = false;
    // Whether this attempt downloaded anything: a disk that then fails to decode or verify came
    // from the server, not from damage to what was saved.
    let mut fetched = false;
    let mut done = 0;
    let last = std::sync::Mutex::new(std::time::Instant::now());
    progress(ImageProgress::Download { bytes: done, total });
    let fed: Result<(), ImageError> = async {
        for (index, asset) in image.assets().iter().enumerate() {
            let (owner, stop) = (tx.clone(), closed.clone());
            let mut partial = blocking(move || {
                super::image_cache::verification::cancelled(&stop)?;
                owner.resume_asset(index)
            })
            .await?;
            let chunk = matches!(asset.role(), super::image_types::ImageAssetRole::Chunk(_));
            if partial.is_none() {
                if let Some(decoder) = decoder.clone().filter(|_| chunk) {
                    // Kept from an earlier run and rehashed above; the decoder starts over.
                    let owner = tx.clone();
                    blocking(move || owner.replay(index, &decoder)).await?;
                }
                done += asset.bytes();
                progress(ImageProgress::DownloadRetained { bytes: done, total });
                continue;
            }
            let url = format!("{}{}", asset.location().base(), asset.location().leaf());
            let mut restarted = false;
            while let Some(super::image_cache::Partial { file, offset, hash }) = partial.take() {
                let from = (offset > 0).then_some((offset, hash));
                let feed = decoder.clone().filter(|_| chunk);
                let resumed = from.is_some();
                let mut replayed = Ok(());
                if let Some((offset, _)) = &from {
                    let offset = *offset;
                    progress(ImageProgress::DownloadRetained {
                        bytes: done + offset,
                        total,
                    });
                    if let Some(decoder) = feed.clone() {
                        let owner = tx.clone();
                        replayed =
                            blocking(move || owner.replay_prefix(index, offset, &decoder)).await;
                    }
                }
                let result = match replayed {
                    Err(error) => Err(error),
                    Ok(()) => {
                        let mut file = asset_writer(file, tx.clone(), feed.clone());
                        client
                            .transfer_from(
                                &url,
                                &mut file,
                                asset.bytes(),
                                (Some(asset.bytes()), asset.sha256()),
                                from,
                                closed.clone(),
                                |bytes| {
                                    let now = std::time::Instant::now();
                                    let mut last = last.lock().unwrap();
                                    if now.saturating_duration_since(*last) >= PROGRESS_INTERVAL {
                                        *last = now;
                                        progress(ImageProgress::Download {
                                            bytes: done + bytes,
                                            total,
                                        })
                                    }
                                },
                            )
                            .await
                    }
                };
                let result = match result {
                    Ok(Transferred::Done) => {
                        let (owner, stop) = (tx.clone(), closed.clone());
                        blocking(move || {
                            super::image_cache::verification::cancelled(&stop)?;
                            owner.finish_asset(index)
                        })
                        .await
                        .map(|()| true)
                    }
                    Ok(Transferred::Restart) => Ok(false),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(true) => fetched = true,
                    // The server would not continue, or the kept prefix failed the whole-asset
                    // check: start this asset again from its first byte, once.
                    // A decoder fed a damaged prefix stops, and the write it stopped fails.
                    Ok(false)
                    | Err(ImageError::Integrity)
                    | Err(ImageError::Storage(std::io::ErrorKind::BrokenPipe))
                        if resumed && !restarted =>
                    {
                        restarted = true;
                        // The decoder already has this chunk's kept prefix.
                        if feed.is_some() {
                            abandoned = true;
                            decoder = None;
                        }
                        let owner = tx.clone();
                        let file = blocking(move || owner.start_asset(index))
                            .await?
                            .ok_or(ImageError::Integrity)?;
                        partial = Some(super::image_cache::Partial {
                            file,
                            offset: 0,
                            hash: sha2::Digest::new(),
                        });
                    }
                    Ok(false) => return Err(ImageError::Network("image status")),
                    Err(error) => {
                        if error == ImageError::Integrity {
                            downloaded.store(true, std::sync::atomic::Ordering::Release);
                            // The bytes are wrong: never resume from them.
                            let owner = tx.clone();
                            let _ = blocking(move || owner.start_asset(index).map(drop)).await;
                        }
                        return Err(error);
                    }
                }
            }
            done += asset.bytes();
            progress(ImageProgress::Download { bytes: done, total });
        }
        Ok(())
    }
    .await;
    drop(decoder);
    if let Some(job) = decoding {
        let decoded = job
            .await
            .map_err(|_| ImageError::Storage(std::io::ErrorKind::Other))?;
        // A stopped decoder is why a write failed; otherwise the download failed first.
        if let (
            false,
            Err(ImageError::Storage(std::io::ErrorKind::BrokenPipe)) | Ok(()),
            Err(error),
        ) = (abandoned, &fed, decoded)
        {
            return Err(served(error, fetched, downloaded));
        }
    }
    fed?;
    progress(ImageProgress::Verifying);
    let tx = std::sync::Arc::try_unwrap(tx).map_err(|_| ImageError::Busy)?;
    let set = blocking(move || tx.commit(&closed))
        .await
        .map_err(|error| served(error, fetched, downloaded))?;
    progress(ImageProgress::Verified);
    Ok(set)
}

#[cfg(test)]
#[path = "image_http_tests.rs"]
mod tests;
