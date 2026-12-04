//! Resuming a partial asset with `Range`, and healing a damaged cache, over real native TLS.
use super::super::super::{
    image_cache,
    image_types::{ImageProgress, ResolvedImage},
};
use super::*;
use image_cache::ImageCache;

fn ok(data: &[u8]) -> Vec<u8> {
    let mut response =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", data.len()).into_bytes();
    response.extend(data);
    response
}
fn partial_content(data: &[u8], from: usize, content_range: &str) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: {content_range}\r\nContent-Length: {}\r\n\r\n",
        data.len() - from
    )
    .into_bytes();
    response.extend(&data[from..]);
    response
}
const BUSY: &[u8] = b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n";
/// A server holding every asset in full, and a client pinned to the image.
async fn serve(image: &mut ResolvedImage, files: &[Vec<u8>]) -> (Server, ImageHttpClient) {
    let server = Server::start(BUSY).await;
    let mut client = server.client(true, "image.invalid");
    client.pin.manifest_sha256 = image.identity().manifest_sha256.clone();
    for (asset, data) in image.assets.iter_mut().zip(files) {
        asset.location.base = client.pin.asset_base.clone();
        server
            .routes
            .lock()
            .unwrap()
            .insert(format!("/{}", asset.location.leaf), ok(data));
    }
    (server, client)
}
fn route(server: &Server, key: String, response: Vec<u8>) {
    server.routes.lock().unwrap().insert(key, response);
}
fn entry(temp: &tempfile::TempDir, image: &ResolvedImage) -> std::path::PathBuf {
    temp.path()
        .join("cache/images/v2")
        .join(&image.identity().manifest_sha256)
}
/// Leaves `prefix` as the partial download of asset `index`, as an interrupted run does.
fn keep_partial(cache: &ImageCache, image: &ResolvedImage, index: usize, prefix: &[u8]) {
    let tx = cache.begin(image).unwrap();
    let mut file = tx.start_asset(index).unwrap().unwrap();
    std::io::Write::write_all(&mut file, prefix).unwrap();
}
fn ranges(server: &Server, leaf: &str) -> Vec<Option<String>> {
    let path = format!("/{leaf}");
    server
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| *p == path)
        .map(|(_, range)| range.clone())
        .collect()
}
async fn acquire(
    image: &ResolvedImage,
    cache: &ImageCache,
    client: &ImageHttpClient,
) -> (Result<(), ImageError>, Vec<ImageProgress>) {
    let (_sender, closed) = watch::channel(false);
    let events = std::sync::Mutex::new(Vec::new());
    let result = acquire_image(image, cache, client, closed, |event| {
        events.lock().unwrap().push(event)
    })
    .await
    .map(drop);
    (result, events.into_inner().unwrap())
}

#[tokio::test]
async fn a_kept_prefix_continues_with_a_matching_partial_response() {
    // Asset 0 is a chunk the disk decodes from as it lands; asset 1 is the kernel.
    for index in [0, 1] {
        let (mut image, files) = image_cache::tests::publication::complete_image();
        let (server, client) = serve(&mut image, &files).await;
        let data = &files[index];
        let half = data.len() / 2;
        let leaf = image.assets[index].location.leaf.clone();
        // Only the range can succeed: a full request for this asset is refused.
        route(&server, format!("/{leaf}"), BUSY.to_vec());
        route(
            &server,
            format!("/{leaf}|bytes={half}-"),
            partial_content(
                data,
                half,
                &format!("bytes {half}-{}/{}", data.len() - 1, data.len()),
            ),
        );
        let temp = tempfile::tempdir().unwrap();
        let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
        keep_partial(&cache, &image, index, &data[..half]);
        let (result, events) = acquire(&image, &cache, &client).await;
        result.unwrap_or_else(|e| panic!("asset {index}: {e:?}"));
        assert_eq!(ranges(&server, &leaf), vec![Some(format!("bytes={half}-"))]);
        assert_eq!(server.calls.load(Ordering::SeqCst), files.len());
        assert!(cache.verified(&image).unwrap().is_some());
        // The kept bytes are a baseline in the totals, counted once.
        let total: u64 = files.iter().map(|f| f.len() as u64).sum();
        let before: u64 = files[..index].iter().map(|f| f.len() as u64).sum();
        assert!(events.contains(&ImageProgress::DownloadRetained {
            bytes: before + half as u64,
            total
        }));
    }
}

#[tokio::test]
async fn a_server_that_ignores_or_refuses_the_range_restarts_the_asset_cleanly() {
    let (image, files) = image_cache::tests::publication::complete_image();
    let half = files[0].len() / 2;
    let wrong_total = format!("bytes {half}-{}/{}", files[0].len(), files[0].len() + 1);
    let wrong_start = format!("bytes 0-{}/{}", files[0].len() - 1, files[0].len());
    for range in [
        None, // the plain 200
        Some(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n".to_vec()),
        Some(partial_content(&files[0], half, &wrong_total)),
        Some(partial_content(&files[0], half, &wrong_start)),
    ] {
        let mut image = image.clone();
        let (server, client) = serve(&mut image, &files).await;
        let leaf = image.assets[0].location.leaf.clone();
        if let Some(response) = range {
            route(&server, format!("/{leaf}|bytes={half}-"), response);
        }
        let temp = tempfile::tempdir().unwrap();
        let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
        keep_partial(&cache, &image, 0, &files[0][..half]);
        let (result, _) = acquire(&image, &cache, &client).await;
        result.unwrap();
        // One refused continuation, then the whole asset from its first byte.
        assert_eq!(
            ranges(&server, &leaf),
            vec![Some(format!("bytes={half}-")), None]
        );
        assert_eq!(server.calls.load(Ordering::SeqCst), files.len() + 1);
        assert!(cache.verified(&image).unwrap().is_some());
    }
}

#[tokio::test]
async fn a_damaged_or_altered_prefix_is_caught_by_the_whole_asset_hash() {
    for index in [0, 1] {
        let (mut image, files) = image_cache::tests::publication::complete_image();
        let (server, client) = serve(&mut image, &files).await;
        let data = &files[index];
        let half = data.len() / 2;
        let leaf = image.assets[index].location.leaf.clone();
        // An honest server continues from the kept length; the kept bytes are what is wrong.
        route(
            &server,
            format!("/{leaf}|bytes={half}-"),
            partial_content(
                data,
                half,
                &format!("bytes {half}-{}/{}", data.len() - 1, data.len()),
            ),
        );
        let temp = tempfile::tempdir().unwrap();
        let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
        let mut altered = data[..half].to_vec();
        altered[0] ^= 0xff;
        keep_partial(&cache, &image, index, &altered);
        let (result, events) = acquire(&image, &cache, &client).await;
        result.unwrap();
        assert_eq!(
            ranges(&server, &leaf),
            vec![Some(format!("bytes={half}-")), None]
        );
        assert!(
            !events.contains(&ImageProgress::Refetching),
            "a bad partial is not a damaged cache"
        );
        assert!(cache.verified(&image).unwrap().is_some());

        // The same, when a clean restart is refused too: the bad prefix is discarded, never resumed.
        let (mut image, files) = image_cache::tests::publication::complete_image();
        let (server, client) = serve(&mut image, &files).await;
        route(&server, format!("/{leaf}"), BUSY.to_vec());
        route(
            &server,
            format!("/{leaf}|bytes={half}-"),
            partial_content(
                &files[index],
                half,
                &format!("bytes {half}-{}/{}", data.len() - 1, data.len()),
            ),
        );
        let temp = tempfile::tempdir().unwrap();
        let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
        keep_partial(&cache, &image, index, &altered);
        let (result, _) = acquire(&image, &cache, &client).await;
        assert_eq!(result, Err(ImageError::Network("image status")));
        let pending = entry(&temp, &image).join(format!("staging/pending-{index}"));
        assert_eq!(std::fs::metadata(pending).unwrap().len(), 0);
        assert!(cache.verified(&image).unwrap().is_none());
    }
}

#[tokio::test]
async fn download_progress_counts_every_asset_against_one_total() {
    let (mut image, files) = image_cache::tests::publication::complete_image();
    let (_server, client) = serve(&mut image, &files).await;
    let temp = tempfile::tempdir().unwrap();
    let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
    // Asset 0 finished in an earlier run; it is kept and counted as a baseline.
    let tx = cache.begin(&image).unwrap();
    let mut file = tx.start_asset(0).unwrap().unwrap();
    std::io::Write::write_all(&mut file, &files[0]).unwrap();
    drop(file);
    tx.finish_asset(0).unwrap();
    drop(tx);
    let (result, events) = acquire(&image, &cache, &client).await;
    result.unwrap();
    let total: u64 = files.iter().map(|f| f.len() as u64).sum();
    let counts: Vec<(u64, bool)> = events
        .iter()
        .filter_map(|event| match *event {
            ImageProgress::Download { bytes, total: t } => Some((bytes, t, false)),
            ImageProgress::DownloadRetained { bytes, total: t } => Some((bytes, t, true)),
            _ => None,
        })
        .map(|(bytes, t, kept)| {
            assert_eq!(t, total);
            (bytes, kept)
        })
        .collect();
    assert_eq!(counts.first(), Some(&(0, false)));
    assert_eq!(counts.get(1), Some(&(files[0].len() as u64, true)));
    assert_eq!(counts.last(), Some(&(total, false)));
    assert!(counts.windows(2).all(|p| p[0].0 <= p[1].0));
}

/// Overwrites the start of a committed asset in place, as disk damage would.
fn damage(temp: &tempfile::TempDir, image: &ResolvedImage, index: usize) {
    use std::io::{Seek, Write};
    let path = entry(temp, image).join(format!("generation-1/asset-{index}"));
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(std::io::SeekFrom::Start(0)).unwrap();
    file.write_all(b"XX").unwrap();
}
async fn wait_for_sweep(temp: &tempfile::TempDir) -> Vec<String> {
    let versioned = temp.path().join("cache/images/v2");
    for _ in 0..100 {
        let left: Vec<String> = std::fs::read_dir(&versioned)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("discarded-"))
            .collect();
        if left.is_empty() {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("set-aside cache was not deleted");
}

#[tokio::test]
async fn a_damaged_cache_is_set_aside_and_fetched_again_once() {
    let (mut image, files) = image_cache::tests::publication::complete_image();
    let (server, client) = serve(&mut image, &files).await;
    let temp = tempfile::tempdir().unwrap();
    let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
    acquire(&image, &cache, &client).await.0.unwrap();
    assert_eq!(server.calls.load(Ordering::SeqCst), files.len());
    // Neighbours that must survive: another manifest's cache, and a file beside the cache.
    let other = temp.path().join("cache/images/v2").join("b".repeat(64));
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("ready.json"), b"another manifest").unwrap();
    std::fs::write(temp.path().join("local-vm-v1"), b"workspace").unwrap();
    damage(&temp, &image, 1);
    assert_eq!(cache.verified(&image).err(), Some(ImageError::Integrity));

    let (result, events) = acquire(&image, &cache, &client).await;
    result.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == ImageProgress::Refetching)
            .count(),
        1
    );
    assert_eq!(server.calls.load(Ordering::SeqCst), 2 * files.len());
    assert!(cache.verified(&image).unwrap().is_some());
    wait_for_sweep(&temp).await;
    assert_eq!(
        std::fs::read(other.join("ready.json")).unwrap(),
        b"another manifest"
    );
    assert_eq!(
        std::fs::read(temp.path().join("local-vm-v1")).unwrap(),
        b"workspace"
    );
}

#[tokio::test]
async fn a_second_damaged_download_stops_without_fetching_again() {
    let (mut image, files) = image_cache::tests::publication::complete_image();
    let (server, client) = serve(&mut image, &files).await;
    let temp = tempfile::tempdir().unwrap();
    let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
    acquire(&image, &cache, &client).await.0.unwrap();
    damage(&temp, &image, 1);
    // The fresh copy is wrong too.
    let mut wrong = files[1].clone();
    wrong[0] ^= 0xff;
    route(
        &server,
        format!("/{}", image.assets[1].location.leaf),
        ok(&wrong),
    );
    let (result, events) = acquire(&image, &cache, &client).await;
    assert_eq!(result, Err(ImageError::StillDamaged));
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == ImageProgress::Refetching)
            .count(),
        1
    );
    // The first download, then one refetch that stopped at the bad asset: no loop.
    assert_eq!(server.calls.load(Ordering::SeqCst), files.len() + 2);
    assert!(cache.verified(&image).unwrap().is_none());
    wait_for_sweep(&temp).await;
}

#[tokio::test]
async fn a_server_sending_wrong_bytes_is_not_mistaken_for_a_damaged_cache() {
    let (mut image, files) = image_cache::tests::publication::complete_image();
    let (server, client) = serve(&mut image, &files).await;
    let mut wrong = files[1].clone();
    wrong[0] ^= 0xff;
    route(
        &server,
        format!("/{}", image.assets[1].location.leaf),
        ok(&wrong),
    );
    let temp = tempfile::tempdir().unwrap();
    let cache = ImageCache::open(&temp.path().join("cache")).unwrap();
    let (result, events) = acquire(&image, &cache, &client).await;
    assert_eq!(result, Err(ImageError::Integrity));
    assert!(!events.contains(&ImageProgress::Refetching));
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    // The finished chunk stays; the bad asset's bytes are not kept to resume from.
    let staging = entry(&temp, &image).join("staging");
    assert!(staging.join("asset-0").is_file());
    assert_eq!(
        std::fs::metadata(staging.join("pending-1")).unwrap().len(),
        0
    );
}
