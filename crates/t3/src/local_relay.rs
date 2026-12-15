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
    mut client: UnixStream,
    target: EgressHost,
    mut peer: UnixStream,
    lease: crate::DispatchLease,
    cancel: CancellationToken,
) -> Result<(), ProviderError> {
    lease.check()?;
    let remaining = lease.expires_at().saturating_sub(crate::types::now_ms()?);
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
        lease.check()?;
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
        result=tokio::time::timeout(std::time::Duration::from_millis(remaining),operation)=>result.map_err(|_|ProviderError::Expired)?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
