//! Single-use relay between already confined Unix sockets. No DNS, TCP listener
//! or ambient configuration is available to this boundary.
use crate::{
    ProviderError,
    bridge::{EgressHost, connect_target},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use tokio_util::sync::CancellationToken;

/// Serve one authorized CONNECT request on an existing private channel. The
/// trusted caller supplies the peer for one exact authority, never a hostname
/// or port chosen by the requester. Cancellation closes both streams.
///
/// # Errors
///
/// Refuses invalid, incomplete or mismatched headers, timeout and transport errors.
pub async fn relay_local(
    client: UnixStream,
    target: EgressHost,
    peer: UnixStream,
    lease: crate::DispatchLease,
    cancel: CancellationToken,
) -> Result<(), ProviderError> {
    relay_to(client, target, || Ok(peer), Window::Role(lease), cancel).await
}

/// A transport deadline is not a dispatch lease. Invoice uses its durable
/// one-shot grant and independent heartbeat monitor for effect authority.
pub(crate) enum Window {
    Role(crate::DispatchLease),
    Transport(std::time::Duration),
}

impl Window {
    fn remaining(&self) -> Result<std::time::Duration, ProviderError> {
        match self {
            Self::Role(lease) => {
                lease.check()?;
                Ok(std::time::Duration::from_millis(
                    lease.expires_at().saturating_sub(crate::types::now_ms()?),
                ))
            }
            Self::Transport(limit) => Ok(*limit),
        }
    }
}

pub(crate) async fn relay_to(
    mut client: UnixStream,
    target: EgressHost,
    connect: impl FnOnce() -> Result<UnixStream, ProviderError>,
    window: Window,
    cancel: CancellationToken,
) -> Result<(), ProviderError> {
    let remaining = window.remaining()?;
    let operation = async {
        let mut header = Vec::with_capacity(256);
        while !header.ends_with(b"\r\n\r\n") {
            if header.len() >= 8192 {
                return Err(ProviderError::Protocol);
            }
            header.push(
                client
                    .read_u8()
                    .await
                    .map_err(|_| ProviderError::Protocol)?,
            );
        }
        if connect_target(&header)? != target {
            return Err(ProviderError::Scope);
        }
        window.remaining()?;
        let mut peer = connect()?;
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .map_err(|_| ProviderError::Transport)?;
        tokio::io::copy_bidirectional(&mut client, &mut peer)
            .await
            .map_err(|_| ProviderError::Transport)?;
        Ok(())
    };
    tokio::select! {
        biased;
        ()=cancel.cancelled()=>Err(ProviderError::Cancelled),
        result=tokio::time::timeout(remaining,operation)=>result.map_err(|_|ProviderError::Expired)?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn confined_stdio_peer_requests_exact_destination_before_rpc() {
        for target in [EgressHost::Auth, EgressHost::ChatGpt] {
            let (mut client, incoming) = UnixStream::pair().unwrap();
            let (peer, mut server) = UnixStream::pair().unwrap();
            let cancel = CancellationToken::new();
            let relay = tokio::spawn(relay_to(
                incoming,
                target,
                move || Ok(peer),
                Window::Transport(std::time::Duration::from_secs(3)),
                cancel.clone(),
            ));
            let (reader, writer) = client.split();
            let connected = crate::broker::request_relay(reader, writer).await;
            if target == EgressHost::Auth {
                assert!(connected.is_err());
                assert!(matches!(relay.await.unwrap(), Err(ProviderError::Scope)));
                assert!(server.read_u8().await.is_err());
            } else {
                connected.unwrap();
                server.write_all(b"rpc").await.unwrap();
                let mut rpc = [0; 3];
                client.read_exact(&mut rpc).await.unwrap();
                assert_eq!(&rpc, b"rpc");
                cancel.cancel();
                assert!(matches!(
                    relay.await.unwrap(),
                    Err(ProviderError::Cancelled)
                ));
            }
        }
    }

    #[tokio::test]
    async fn destination_is_created_only_after_authority_and_lease_checks() {
        for expired in [true, false] {
            let (mut client, incoming) = UnixStream::pair().unwrap();
            client
                .write_all(b"CONNECT chatgpt.com:443 HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            let lease = crate::DispatchLease::new(
                1,
                crate::types::now_ms().unwrap() + if expired { 0 } else { 5000 },
            )
            .unwrap();
            let opened = std::cell::Cell::new(false);
            let result = relay_to(
                incoming,
                EgressHost::Auth,
                || {
                    opened.set(true);
                    Err(ProviderError::Transport)
                },
                Window::Role(lease),
                CancellationToken::new(),
            )
            .await;
            assert!(!opened.get());
            assert!(matches!(
                (expired, result),
                (true, Err(ProviderError::Expired)) | (false, Err(ProviderError::Scope))
            ));
        }
    }

    #[tokio::test]
    async fn expiry_closes_idle_peer_without_forwarding() {
        let (_client, incoming) = UnixStream::pair().unwrap();
        let (peer, mut server) = UnixStream::pair().unwrap();
        let lease = crate::DispatchLease::new(1, crate::types::now_ms().unwrap() + 100).unwrap();
        let result = relay_local(
            incoming,
            EgressHost::ChatGpt,
            peer,
            lease,
            CancellationToken::new(),
        )
        .await;
        assert!(matches!(result, Err(ProviderError::Expired)));
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn relay_is_bound_to_one_local_peer_and_stops_on_revocation() {
        for target in [EgressHost::Auth, EgressHost::ChatGpt] {
            let (mut client, incoming) = UnixStream::pair().unwrap();
            let (peer, mut server) = UnixStream::pair().unwrap();
            let cancel = CancellationToken::new();
            let lease =
                crate::DispatchLease::new(1, crate::types::now_ms().unwrap() + 5000).unwrap();
            let task = tokio::spawn(relay_local(incoming, target, peer, lease, cancel.clone()));
            client
                .write_all(b"CONNECT chatgpt.com:443 HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            if target == EgressHost::Auth {
                assert!(matches!(task.await.unwrap(), Err(ProviderError::Scope)));
            } else {
                let mut reply = [0; 39];
                client.read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"HTTP/1.1 200 Connection Established\r\n\r\n");
                client.write_all(b"test").await.unwrap();
                let mut data = [0; 4];
                server.read_exact(&mut data).await.unwrap();
                assert_eq!(&data, b"test");
                server.write_all(b"done").await.unwrap();
                client.read_exact(&mut data).await.unwrap();
                assert_eq!(&data, b"done");
                cancel.cancel();
                assert!(matches!(task.await.unwrap(), Err(ProviderError::Cancelled)));
            }
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        }
    }
}
