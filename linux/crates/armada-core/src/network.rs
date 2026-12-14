use std::os::fd::{FromRawFd, OwnedFd};
use std::time::Duration;

use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

pub struct NetworkMonitorHandle {
    cancel: CancellationToken,
}

impl NetworkMonitorHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

pub fn start_network_monitor(events_tx: mpsc::Sender<()>) -> NetworkMonitorHandle {
    let cancel = CancellationToken::new();
    let cancel_task = cancel.clone();

    tokio::spawn(async move {
        if let Err(e) = run_netlink_loop(events_tx, &cancel_task).await {
            warn!("netlink network monitor stopped/unavailable: {e}");
        }
    });

    NetworkMonitorHandle { cancel }
}

async fn run_netlink_loop(
    events_tx: mpsc::Sender<()>,
    cancel: &CancellationToken,
) -> std::io::Result<()> {
    let fd = unsafe {
        let raw = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        );
        if raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(raw)
    };

    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as u32;

    let rc = unsafe {
        use std::os::fd::AsRawFd;
        libc::bind(
            fd.as_raw_fd(),
            (&addr as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }

    let async_fd = unsafe { AsyncFd::register(fd) }.map_err(|e| e.into_parts().1)?;
    let mut buf = [0u8; 8192];

    loop {
        let mut saw_change = false;
        tokio::select! {
            _ = cancel.cancelled() => break,
            ready = async_fd.readable() => {
                let mut guard = ready?;
                loop {
                    use std::os::fd::AsRawFd;
                    let n = unsafe {
                        libc::recv(
                            guard.get_inner().as_raw_fd(),
                            buf.as_mut_ptr().cast::<libc::c_void>(),
                            buf.len(),
                            0,
                        )
                    };
                    if n < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::WouldBlock {
                            guard.clear_ready();
                            break;
                        }
                        return Err(err);
                    }
                    if n == 0 {
                        break;
                    }
                    saw_change = true;
                }
            }
        }

        if saw_change {
            // Debounce bursty netlink events (e.g., DHCP + link up) over 500ms
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            // Drain any additional buffered messages during debounce window
            if let Ok(mut guard) = async_fd.try_io(tokio::io::Interest::READABLE, |inner| {
                use std::os::fd::AsRawFd;
                loop {
                    let n = unsafe {
                        libc::recv(
                            inner.as_raw_fd(),
                            buf.as_mut_ptr().cast::<libc::c_void>(),
                            buf.len(),
                            0,
                        )
                    };
                    if n <= 0 {
                        break;
                    }
                }
                Ok(())
            }) {
                let _ = &mut guard;
            }
            debug!("netlink observed network interface/address change");
            if events_tx.send(()).await.is_err() {
                break;
            }
        }
    }

    Ok(())
}
