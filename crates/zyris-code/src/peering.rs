//! Receiving an artifact from attacca over p2p.
//!
//! **attacca dials this node, offers the file, and this node pulls it into its inbox** — the same
//! path any peer of the account sends by (`request_file`). So what this side does is be dialable:
//! an iroh endpoint on a key of its own, its address published with proof of the key, and the
//! accept loop (`serve_peers`) running. Only the account's own nodes get past the accept loop, and
//! attacca's server peers are on that list.
//!
//! **Nothing here is needed to use the app.** If the endpoint cannot be bound or the address cannot
//! be published, a warning is logged and an artifact falls back to its web link.
//!
//! **One identity per window.** Each window is its own node, and attacca refuses one key published
//! by two live nodes — so the key, the ledger, the inbox and the transfer log live under
//! `<config>/peer/<node name>/`, and the node name is already unique among live windows.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use tokio::sync::{watch, OnceCell};
use zyris_attacca::{AttaccaApi, AttaccaApiClient};
use zyris_capkit::transfer::{serve_peers, PeerDirectory, Rendezvous, TransferConfig};
use zyris_p2p::iroh;

/// How long one artifact may take: the offer, and the pull that follows it.
const FETCH_DEADLINE: Duration = Duration::from_secs(60);
/// How often the transfer log is read while waiting for the pull to land.
const FETCH_POLL: Duration = Duration::from_millis(200);

/// This window's p2p receiving side. Cheap to clone; every clone is the same one.
#[derive(Clone)]
pub struct Peering {
    dir: PathBuf,
    /// Set once the endpoint is bound and the accept loop runs. Unset means fetching cannot work.
    ready: Arc<OnceCell<()>>,
}

impl Peering {
    /// Starts the receiving side in the background, following the connection through reconnects:
    /// the first one binds the endpoint and starts accepting, every one publishes the address.
    pub fn spawn(
        dir: PathBuf,
        mut api_rx: watch::Receiver<Option<Arc<AttaccaApiClient>>>,
    ) -> Peering {
        let peering = Peering { dir, ready: Arc::new(OnceCell::new()) };
        let this = peering.clone();
        tokio::spawn(async move {
            let rendezvous = Rendezvous::default();
            let mut bound: Option<(iroh::Endpoint, iroh::SecretKey)> = None;
            loop {
                let api = api_rx.borrow_and_update().clone();
                if let Some(api) = api {
                    // The generated client is not `Clone`; its handle is.
                    rendezvous.set(zyris::CapabilityClient::from_handle(api.handle().clone()));
                    if bound.is_none() {
                        match this.bind(&api, &rendezvous).await {
                            Ok(b) => bound = Some(b),
                            Err(e) => tracing::warn!(
                                error = %format!("{e:#}"),
                                "p2p receiving is off; artifacts open by their web link"
                            ),
                        }
                    }
                    if let Some((endpoint, secret)) = &bound {
                        publish(&api, endpoint, secret).await;
                    }
                }
                if api_rx.changed().await.is_err() {
                    return;
                }
            }
        });
        peering
    }

    async fn bind(
        &self,
        api: &AttaccaApiClient,
        rendezvous: &Rendezvous,
    ) -> anyhow::Result<(iroh::Endpoint, iroh::SecretKey)> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        let secret = zyris_p2p::key::load_or_create(&self.dir.join("iroh-secret.key"))
            .await
            .context("could not load this window's peer key")?;
        let relay = match api.peer_relay().await {
            Ok(Some(url)) => Some(url.parse().map_err(|e| anyhow!("relay URL {url:?}: {e}"))?),
            Ok(None) => None,
            Err(e) => return Err(anyhow!("could not ask for attacca's relay: {e}")),
        };
        let endpoint = zyris_p2p::endpoint::private_endpoint(secret.clone(), relay)
            .await
            .map_err(|e| anyhow!("could not bind the peer endpoint: {e}"))?;
        let config = TransferConfig {
            inbox: self.inbox(),
            // Beside the inbox, never inside it: the inbox's top level is one folder per sender.
            undo: self.dir.join("undo"),
            audit: Some(self.audit()),
            ..TransferConfig::default()
        };
        tokio::spawn(serve_peers(
            endpoint.clone(),
            Arc::new(rendezvous.clone()) as Arc<dyn PeerDirectory>,
            config,
            zyris_p2p::tofu::TofuStore::new(self.dir.join("peers.json")),
            endpoint.id().to_string(),
        ));
        let _ = self.ready.set(());
        tracing::info!(inbox = %self.inbox().display(), "receiving artifacts over p2p");
        Ok((endpoint, secret))
    }

    fn inbox(&self) -> PathBuf {
        self.dir.join("inbox")
    }

    fn audit(&self) -> PathBuf {
        self.dir.join("transfers.jsonl")
    }

    /// Has attacca hand the file over, and returns where it landed.
    pub async fn fetch(&self, api: &AttaccaApiClient, file_id: &str) -> anyhow::Result<PathBuf> {
        if !self.ready.initialized() {
            return Err(anyhow!("p2p receiving is not running"));
        }
        let audit = self.audit();
        let seen = line_count(&audit).await;
        tokio::time::timeout(FETCH_DEADLINE, async {
            let offered = api
                .request_file(file_id.to_string())
                .await
                .map_err(|e| anyhow!("attacca could not hand the file over: {e}"))?;
            // The offer returns once taken; the pull lands after it, and the transfer log is where
            // it says so — with the hash it checked.
            loop {
                if let Some(path) = landed(&audit, seen, &offered.sha256).await {
                    return Ok(path);
                }
                tokio::time::sleep(FETCH_POLL).await;
            }
        })
        .await
        .map_err(|_| anyhow!("the file did not arrive within {}s", FETCH_DEADLINE.as_secs()))?
    }
}

/// Where this window's peer state lives: `<config>/peer/<node name>`.
pub fn dir() -> Option<PathBuf> {
    Some(dir_in(&crate::conn::app_dir()?, &crate::conn::node_name()))
}

fn dir_in(app_dir: &Path, node_name: &str) -> PathBuf {
    app_dir.join("peer").join(node_name)
}

/// Says where this node can be reached, proving it holds the key; an attacca without the proof
/// calls gets the plain publish. Not fatal either way — the next connection publishes again.
async fn publish(api: &AttaccaApiClient, endpoint: &iroh::Endpoint, secret: &iroh::SecretKey) {
    let id = endpoint.id().to_string();
    let addrs: Vec<String> = endpoint.addr().ip_addrs().map(|a| a.to_string()).collect();
    let signed = async {
        let nonce = api.peer_challenge().await?;
        let signature = zyris_p2p::publish_proof::sign_publish_challenge(secret, &nonce);
        api.peer_publish_signed(id.clone(), addrs.clone(), nonce, signature).await
    };
    let result = match signed.await {
        Err(e)
            if matches!(
                e.code,
                zyris::ErrorCode::CapabilityNotAnnounced | zyris::ErrorCode::MethodNotFound
            ) =>
        {
            api.peer_publish(id.clone(), addrs.clone()).await
        }
        other => other,
    };
    match result {
        Ok(()) => {
            tracing::info!(endpoint_id = %id, addrs = %addrs.join(", "), "published the p2p address")
        }
        Err(e) => tracing::warn!(error = %e, "could not publish the p2p address"),
    }
}

async fn line_count(path: &Path) -> usize {
    tokio::fs::read_to_string(path).await.map(|s| s.lines().count()).unwrap_or(0)
}

/// The file a transfer log line after the first `skip` says arrived with this hash.
async fn landed(audit: &Path, skip: usize, sha256: &str) -> Option<PathBuf> {
    let text = tokio::fs::read_to_string(audit).await.ok()?;
    text.lines()
        .skip(skip)
        // Read as JSON rather than `AuditLine`, which upstream only writes.
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["sha256"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(sha256)))
        .and_then(|line| line["written"].as_str().map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zyris_capkit::transfer::AuditLine;

    fn line(sha: &str, written: &str) -> String {
        serde_json::to_string(&AuditLine {
            at_ms: 1,
            peer_slug: "attacca/server/a".into(),
            peer_endpoint: "e".into(),
            name: "a.md".into(),
            bytes: 1,
            sha256: sha.into(),
            written: written.into(),
            replaced: false,
            undo: None,
            direct: true,
        })
        .unwrap()
    }

    /// The pull is found by its hash, and only among lines written after the fetch began — an
    /// earlier copy of the same file is not this one.
    #[tokio::test]
    async fn fetch_finds_the_offered_file_by_its_hash() {
        let d = tempfile::tempdir().unwrap();
        let audit = d.path().join("transfers.jsonl");
        tokio::fs::write(&audit, format!("{}\n", line("ab", "/old"))).await.unwrap();
        let seen = line_count(&audit).await;
        assert_eq!(landed(&audit, seen, "ab").await, None, "an earlier copy counted");

        let more =
            format!("{}\n{}\n{}\n", line("ab", "/old"), line("cd", "/x"), line("AB", "/new"));
        tokio::fs::write(&audit, more).await.unwrap();
        assert_eq!(landed(&audit, seen, "ab").await, Some(PathBuf::from("/new")));
        assert_eq!(landed(&audit, seen, "ef").await, None, "a hash nobody sent matched");
    }

    #[test]
    fn each_window_has_its_own_identity() {
        let app = Path::new("/c/zyris-code");
        assert_ne!(dir_in(app, "app"), dir_in(app, "app-2"));
        assert!(dir_in(app, "app").starts_with(app));
    }
}
