//! Hashing a download that the release reports no digest for.

use std::{
    collections::BTreeSet,
    sync::Arc,
};

use pnpm_network::ThrottledClient;
use ssri::{
    Algorithm,
    Integrity,
    IntegrityOpts,
};

use super::result::host;
use crate::{
    error::ToolResolverError,
    variants::Download,
};

/// Maximum size of a single download retained in memory for store ingestion.
/// Larger downloads still stream through the hasher and fall back to a
/// normal store fetch if needed.
const MAX_CACHED_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Download and hash what the host installs when it has no hash yet.
/// Another platform's download is left without one, unless it is the same
/// file: hashing it would fetch a file this machine never runs.
pub(super) async fn hash_host_download(
    http_client: &ThrottledClient,
    download_cache: Option<&super::DownloadCacheFn>,
    downloads: &mut [Download],
) -> Result<(), ToolResolverError> {
    let host = host();
    let urls: BTreeSet<String> = downloads
        .iter()
        .filter(|download| download.integrity.is_none())
        .filter(|download| download.is_for(&host))
        .map(|download| download.url.clone())
        .collect();
    for url in urls {
        let integrity =
            hash_with_limit(http_client, download_cache, &url, MAX_CACHED_DOWNLOAD_BYTES).await?;
        for download in downloads
            .iter_mut()
            .filter(|download| download.url == url)
        {
            download.integrity = Some(integrity.clone());
        }
    }
    Ok(())
}

/// The hash of the file at `url`, read as it arrives, retaining up to
/// `max_cached_bytes` for `download_cache`.
pub(super) async fn hash_with_limit(
    http_client: &ThrottledClient,
    download_cache: Option<&super::DownloadCacheFn>,
    url: &str,
    max_cached_bytes: usize,
) -> Result<Integrity, ToolResolverError> {
    let failed =
        |error| ToolResolverError::Download { url: url.to_string(), error: Arc::new(error) };
    let client = http_client.acquire_for_url(url).await.map_err(failed)?;
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let mut hasher = IntegrityOpts::new().algorithm(Algorithm::Sha256);
    let mut bytes = download_cache.map(|_| Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        hasher.input(&chunk);
        if let Some(buffer) = &mut bytes {
            if buffer.len().saturating_add(chunk.len()) <= max_cached_bytes {
                buffer.extend_from_slice(&chunk);
            } else {
                bytes = None;
            }
        }
    }
    let integrity = hasher.result();
    if let (Some(cache), Some(bytes)) = (download_cache, bytes) {
        cache(url, &integrity, bytes);
    }
    Ok(integrity)
}
