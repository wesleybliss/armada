use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{ArmadaError, Result};
use crate::protocol::{
    read_json_frame, write_frame, write_json_frame, DataStreamAck, DataStreamFooter,
    DataStreamHeader, FileOfferItem, DATA_CHUNK_SIZE, STREAM_DATA,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Outgoing,
    Incoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Offered,
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferItemInfo {
    pub file_id: String,
    pub name: String,
    pub size: u64,
    pub local_path: Option<PathBuf>,
    pub bytes_transferred: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub transfer_id: String,
    pub peer_id: String,
    pub direction: TransferDirection,
    pub status: TransferStatus,
    pub items: Vec<TransferItemInfo>,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub error: Option<String>,
}

pub(crate) struct OutgoingTransfer {
    pub snapshot: TransferSnapshot,
    pub source_paths: HashMap<String, PathBuf>,
    pub cancel: CancellationToken,
}

pub(crate) struct IncomingTransfer {
    pub snapshot: TransferSnapshot,
    pub auth_token: String,
    pub peer_fingerprint: String,
    pub active_part_files: HashMap<String, PathBuf>,
    pub cancel: CancellationToken,
}

#[derive(Default)]
pub struct TransferRegistry {
    outgoing: RwLock<HashMap<String, OutgoingTransfer>>,
    incoming: RwLock<HashMap<String, IncomingTransfer>>,
}

impl TransferRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list_snapshots(&self) -> Vec<TransferSnapshot> {
        let mut out = Vec::new();
        for t in self.outgoing.read().await.values() {
            out.push(t.snapshot.clone());
        }
        for t in self.incoming.read().await.values() {
            out.push(t.snapshot.clone());
        }
        out.sort_by(|a, b| a.transfer_id.cmp(&b.transfer_id));
        out
    }

    pub async fn get_snapshot(&self, transfer_id: &str) -> Option<TransferSnapshot> {
        if let Some(t) = self.outgoing.read().await.get(transfer_id) {
            return Some(t.snapshot.clone());
        }
        if let Some(t) = self.incoming.read().await.get(transfer_id) {
            return Some(t.snapshot.clone());
        }
        None
    }

    pub async fn register_outgoing(
        &self,
        transfer_id: String,
        peer_id: String,
        files: Vec<(FileOfferItem, PathBuf)>,
    ) -> TransferSnapshot {
        let total_bytes = files.iter().map(|(i, _)| i.size).sum();
        let mut source_paths = HashMap::new();
        let mut items = Vec::with_capacity(files.len());
        for (item, path) in files {
            source_paths.insert(item.file_id.clone(), path.clone());
            items.push(TransferItemInfo {
                file_id: item.file_id,
                name: item.name,
                size: item.size,
                local_path: Some(path),
                bytes_transferred: 0,
                completed: false,
            });
        }
        let snapshot = TransferSnapshot {
            transfer_id: transfer_id.clone(),
            peer_id,
            direction: TransferDirection::Outgoing,
            status: TransferStatus::Offered,
            items,
            bytes_transferred: 0,
            total_bytes,
            error: None,
        };
        let entry = OutgoingTransfer {
            snapshot: snapshot.clone(),
            source_paths,
            cancel: CancellationToken::new(),
        };
        self.outgoing.write().await.insert(transfer_id, entry);
        snapshot
    }

    pub async fn register_incoming(
        &self,
        transfer_id: String,
        peer_id: String,
        peer_fingerprint: String,
        items: Vec<FileOfferItem>,
    ) -> (TransferSnapshot, String) {
        let auth_token = random_auth_token();
        let total_bytes = items.iter().map(|i| i.size).sum();
        let info_items = items
            .into_iter()
            .map(|i| TransferItemInfo {
                file_id: i.file_id,
                name: i.name,
                size: i.size,
                local_path: None,
                bytes_transferred: 0,
                completed: false,
            })
            .collect();
        let snapshot = TransferSnapshot {
            transfer_id: transfer_id.clone(),
            peer_id,
            direction: TransferDirection::Incoming,
            status: TransferStatus::InProgress,
            items: info_items,
            bytes_transferred: 0,
            total_bytes,
            error: None,
        };
        let entry = IncomingTransfer {
            snapshot: snapshot.clone(),
            auth_token: auth_token.clone(),
            peer_fingerprint,
            active_part_files: HashMap::new(),
            cancel: CancellationToken::new(),
        };
        self.incoming.write().await.insert(transfer_id, entry);
        (snapshot, auth_token)
    }

    pub async fn take_outgoing_cancel_and_items(
        &self,
        transfer_id: &str,
    ) -> Option<(CancellationToken, Vec<(TransferItemInfo, PathBuf)>)> {
        let mut map = self.outgoing.write().await;
        let t = map.get_mut(transfer_id)?;
        if matches!(
            t.snapshot.status,
            TransferStatus::Completed | TransferStatus::Cancelled | TransferStatus::Failed
        ) {
            return None;
        }
        t.snapshot.status = TransferStatus::InProgress;
        let pairs = t
            .snapshot
            .items
            .iter()
            .filter_map(|i| {
                t.source_paths
                    .get(&i.file_id)
                    .map(|p| (i.clone(), p.clone()))
            })
            .collect();
        Some((t.cancel.clone(), pairs))
    }

    pub async fn update_outgoing_progress(
        &self,
        transfer_id: &str,
        file_id: &str,
        file_bytes: u64,
        completed: bool,
    ) -> Option<TransferSnapshot> {
        let mut map = self.outgoing.write().await;
        let t = map.get_mut(transfer_id)?;
        if let Some(item) = t.snapshot.items.iter_mut().find(|i| i.file_id == file_id) {
            item.bytes_transferred = file_bytes;
            item.completed = completed;
        }
        t.snapshot.bytes_transferred = t.snapshot.items.iter().map(|i| i.bytes_transferred).sum();
        Some(t.snapshot.clone())
    }

    pub async fn finish_outgoing(
        &self,
        transfer_id: &str,
        status: TransferStatus,
        error: Option<String>,
    ) -> Option<TransferSnapshot> {
        let mut map = self.outgoing.write().await;
        let t = map.get_mut(transfer_id)?;
        t.snapshot.status = status;
        t.snapshot.error = error;
        Some(t.snapshot.clone())
    }

    pub async fn validate_incoming_stream(
        &self,
        transfer_id: &str,
        file_id: &str,
        auth_token: &str,
        tls_peer_fp: &str,
    ) -> Result<(CancellationToken, String, u64)> {
        let map = self.incoming.read().await;
        let t = map
            .get(transfer_id)
            .ok_or_else(|| ArmadaError::Transfer("unknown transfer_id".into()))?;
        if t.peer_fingerprint != tls_peer_fp {
            return Err(ArmadaError::Security {
                code: "KEY_MISMATCH".into(),
                message: "data stream TLS fingerprint does not match transfer peer".into(),
            });
        }
        if t.auth_token != auth_token {
            return Err(ArmadaError::Transfer("invalid transfer auth_token".into()));
        }
        if t.cancel.is_cancelled()
            || matches!(
                t.snapshot.status,
                TransferStatus::Cancelled | TransferStatus::Failed | TransferStatus::Completed
            )
        {
            return Err(ArmadaError::Cancelled);
        }
        let item = t
            .snapshot
            .items
            .iter()
            .find(|i| i.file_id == file_id)
            .ok_or_else(|| ArmadaError::Transfer("unknown file_id in transfer".into()))?;
        if item.completed {
            return Err(ArmadaError::Transfer("file already completed".into()));
        }
        Ok((t.cancel.clone(), item.name.clone(), item.size))
    }

    pub async fn register_part_file(&self, transfer_id: &str, file_id: &str, part_path: PathBuf) {
        if let Some(t) = self.incoming.write().await.get_mut(transfer_id) {
            t.active_part_files.insert(file_id.to_string(), part_path);
        }
    }

    pub async fn update_incoming_progress(
        &self,
        transfer_id: &str,
        file_id: &str,
        file_bytes: u64,
        completed: bool,
        final_path: Option<PathBuf>,
    ) -> Option<TransferSnapshot> {
        let mut map = self.incoming.write().await;
        let t = map.get_mut(transfer_id)?;
        if completed {
            t.active_part_files.remove(file_id);
        }
        if let Some(item) = t.snapshot.items.iter_mut().find(|i| i.file_id == file_id) {
            item.bytes_transferred = file_bytes;
            item.completed = completed;
            if let Some(p) = final_path {
                item.local_path = Some(p);
            }
        }
        t.snapshot.bytes_transferred = t.snapshot.items.iter().map(|i| i.bytes_transferred).sum();
        if t.snapshot.items.iter().all(|i| i.completed) {
            t.snapshot.status = TransferStatus::Completed;
        }
        Some(t.snapshot.clone())
    }

    pub async fn fail_incoming(&self, transfer_id: &str, error: String) -> Option<TransferSnapshot> {
        let mut map = self.incoming.write().await;
        let t = map.get_mut(transfer_id)?;
        t.cancel.cancel();
        for (_, p) in t.active_part_files.drain() {
            let _ = std::fs::remove_file(p);
        }
        if t.snapshot.status != TransferStatus::Cancelled {
            t.snapshot.status = TransferStatus::Failed;
            t.snapshot.error = Some(error);
        }
        Some(t.snapshot.clone())
    }

    pub async fn cancel_transfer(
        &self,
        transfer_id: &str,
        reason: &str,
    ) -> Option<(String, TransferSnapshot)> {
        if let Some(t) = self.outgoing.write().await.get_mut(transfer_id) {
            if !matches!(
                t.snapshot.status,
                TransferStatus::Completed | TransferStatus::Cancelled | TransferStatus::Failed
            ) {
                t.cancel.cancel();
                t.snapshot.status = TransferStatus::Cancelled;
                t.snapshot.error = Some(reason.to_string());
                return Some((t.snapshot.peer_id.clone(), t.snapshot.clone()));
            }
        }
        if let Some(t) = self.incoming.write().await.get_mut(transfer_id) {
            if !matches!(
                t.snapshot.status,
                TransferStatus::Completed | TransferStatus::Cancelled | TransferStatus::Failed
            ) {
                t.cancel.cancel();
                for (_, p) in t.active_part_files.drain() {
                    let _ = std::fs::remove_file(p);
                }
                t.snapshot.status = TransferStatus::Cancelled;
                t.snapshot.error = Some(reason.to_string());
                return Some((t.snapshot.peer_id.clone(), t.snapshot.clone()));
            }
        }
        None
    }
}

pub fn random_auth_token() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    hex::encode(bytes)
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let sanitized = sanitize_filename(filename);
    let candidate = dir.join(&sanitized);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(&sanitized);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    for idx in 1..10_000 {
        let name = match ext {
            Some(e) => format!("{stem} ({idx}).{e}"),
            None => format!("{stem} ({idx})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{}-{}", Uuid::new_v4(), sanitized))
}

pub async fn stream_send_file<S, F>(
    stream: &mut S,
    transfer_id: &str,
    file_id: &str,
    auth_token: &str,
    path: &Path,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<DataStreamAck>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnMut(u64, u64),
{
    let mut file = File::open(path).await?;
    let total_size = file.metadata().await?.len();

    stream.write_all(&[STREAM_DATA]).await?;
    let header = DataStreamHeader {
        version: 1,
        transfer_id: transfer_id.to_string(),
        file_id: file_id.to_string(),
        auth_token: auth_token.to_string(),
    };
    write_json_frame(stream, &header).await?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DATA_CHUNK_SIZE];
    let mut sent_bytes: u64 = 0;
    let mut last_progress = Instant::now();
    let mut bytes_since_report: u64 = 0;

    loop {
        if cancel.is_cancelled() {
            return Err(ArmadaError::Cancelled);
        }
        let n = tokio::select! {
            _ = cancel.cancelled() => return Err(ArmadaError::Cancelled),
            res = file.read(&mut buf) => res?,
        };
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        write_frame(stream, &buf[..n]).await?;
        sent_bytes += n as u64;
        bytes_since_report += n as u64;

        if bytes_since_report >= 262_144 || last_progress.elapsed().as_millis() >= 100 {
            on_progress(sent_bytes, total_size);
            last_progress = Instant::now();
            bytes_since_report = 0;
        }
    }

    // End-of-stream zero-length marker
    stream.write_all(&0u32.to_be_bytes()).await?;
    let footer = DataStreamFooter {
        sha256: hex::encode(hasher.finalize()),
        total_bytes: sent_bytes,
    };
    write_json_frame(stream, &footer).await?;
    stream.flush().await?;

    on_progress(sent_bytes, total_size);

    let ack: DataStreamAck = read_json_frame(stream).await?;
    if !ack.ok {
        return Err(ArmadaError::Transfer(
            ack.error
                .unwrap_or_else(|| "receiver rejected file".into()),
        ));
    }
    Ok(ack)
}

pub async fn stream_receive_file<S, F>(
    stream: &mut S,
    download_dir: &Path,
    registry: &Arc<TransferRegistry>,
    tls_peer_fp: &str,
    mut on_progress: F,
) -> Result<(String, String, u64, PathBuf)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnMut(&str, &str, u64, u64),
{
    let header: DataStreamHeader = read_json_frame(stream).await?;
    let (cancel, raw_name, expected_size) = match registry
        .validate_incoming_stream(
            &header.transfer_id,
            &header.file_id,
            &header.auth_token,
            tls_peer_fp,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => {
            let _ = write_json_frame(
                stream,
                &DataStreamAck {
                    ok: false,
                    saved_path: None,
                    error: Some(e.to_string()),
                },
            )
            .await;
            return Err(e);
        }
    };

    fs::create_dir_all(download_dir).await?;
    let sanitized = sanitize_filename(&raw_name);
    let part_path = download_dir.join(format!(
        ".{}.{}.{}.armada.part",
        sanitized,
        header.transfer_id.chars().take(8).collect::<String>(),
        Uuid::new_v4().simple()
    ));
    registry
        .register_part_file(&header.transfer_id, &header.file_id, part_path.clone())
        .await;

    let result = receive_chunks_to_part(
        stream,
        &part_path,
        &header,
        expected_size,
        &cancel,
        &mut on_progress,
    )
    .await;

    match result {
        Ok(received_bytes) => {
            let final_path = unique_dest_path(download_dir, &sanitized);
            fs::rename(&part_path, &final_path).await?;
            let ack = DataStreamAck {
                ok: true,
                saved_path: Some(final_path.to_string_lossy().to_string()),
                error: None,
            };
            let _ = write_json_frame(stream, &ack).await;
            Ok((header.transfer_id, header.file_id, received_bytes, final_path))
        }
        Err(e) => {
            let _ = fs::remove_file(&part_path).await;
            let _ = write_json_frame(
                stream,
                &DataStreamAck {
                    ok: false,
                    saved_path: None,
                    error: Some(e.to_string()),
                },
            )
            .await;
            Err(e)
        }
    }
}

async fn receive_chunks_to_part<S, F>(
    stream: &mut S,
    part_path: &Path,
    header: &DataStreamHeader,
    expected_size: u64,
    cancel: &CancellationToken,
    on_progress: &mut F,
) -> Result<u64>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnMut(&str, &str, u64, u64),
{
    let mut file = File::create(part_path).await?;
    let mut hasher = Sha256::new();
    let mut total_received: u64 = 0;
    let mut len_buf = [0u8; 4];
    let mut buf = Vec::with_capacity(DATA_CHUNK_SIZE);
    let mut last_progress = Instant::now();
    let mut bytes_since_report: u64 = 0;

    loop {
        if cancel.is_cancelled() {
            return Err(ArmadaError::Cancelled);
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(ArmadaError::Cancelled),
            res = stream.read_exact(&mut len_buf) => { res?; }
        }
        let chunk_len = u32::from_be_bytes(len_buf) as usize;
        if chunk_len == 0 {
            break;
        }
        if chunk_len > 4 * 1024 * 1024 {
            return Err(ArmadaError::Protocol(format!(
                "data chunk too large: {chunk_len}"
            )));
        }
        buf.resize(chunk_len, 0);
        tokio::select! {
            _ = cancel.cancelled() => return Err(ArmadaError::Cancelled),
            res = stream.read_exact(&mut buf) => { res?; }
        }
        file.write_all(&buf).await?;
        hasher.update(&buf);
        total_received += chunk_len as u64;
        bytes_since_report += chunk_len as u64;

        if bytes_since_report >= 262_144 || last_progress.elapsed().as_millis() >= 100 {
            on_progress(&header.transfer_id, &header.file_id, total_received, expected_size);
            last_progress = Instant::now();
            bytes_since_report = 0;
        }
    }

    file.flush().await?;
    file.sync_all().await?;
    drop(file);

    let footer: DataStreamFooter = read_json_frame(stream).await?;
    let actual_sha = hex::encode(hasher.finalize());
    if total_received != footer.total_bytes || total_received != expected_size {
        return Err(ArmadaError::Transfer(format!(
            "byte count mismatch: got {total_received}, footer {}, expected {expected_size}",
            footer.total_bytes
        )));
    }
    if actual_sha != footer.sha256 {
        return Err(ArmadaError::Transfer(format!(
            "SHA-256 mismatch: expected {}, got {actual_sha}",
            footer.sha256
        )));
    }

    on_progress(&header.transfer_id, &header.file_id, total_received, expected_size);
    Ok(total_received)
}
