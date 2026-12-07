use anyhow::Result;
use log::{LevelFilter, debug, error, info, warn};
use port_check::is_local_port_free;
use quinn::Connection;
use shared::{GatewayConfigResponse, MAX_CONFIG_SIZE, Protocol, ProxyConfigRequest, healthchecks::{self, Ping}};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use tokio::{
    net::{TcpListener, UdpSocket},
    signal,
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

mod configuration;
use configuration::make_gateway_endpoint;

mod proxy_tcp;
use proxy_tcp::proxy_tcp_stream;

mod proxy_udp;
use proxy_udp::proxy_udp_stream;

async fn receive_configuration_from_proxy(connection: Connection) -> Result<ProxyConfigRequest> {
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|e| anyhow::anyhow!("accept bi failed: {e}"))?;

    let bytes = recv
        .read_to_end(MAX_CONFIG_SIZE)
        .await
        .map_err(|e| anyhow::anyhow!("read config failed: {e}"))?;

    let config: ProxyConfigRequest =
        serde_json::from_slice(&bytes).map_err(|e| anyhow::anyhow!("invalid config JSON: {e}"))?;

    info!("received config request from proxy: {:?}", config);

    // Run early check of config to return config error before actually trying to connect
    let response = if config.protocol == Protocol::Tcp {
        if is_local_port_free(config.expose_port) == false {
            debug!(
                "pre-check indicates received config request is invalid because the requested port is already taken"
            );
            GatewayConfigResponse::error(String::from("port already taken"))
        } else {
            debug!("pre-check indicates received config request is valid");
            GatewayConfigResponse::success()
        }
    } else {
        // TODO: Check if UDP port is free
        debug!("pre-check indicates received config request is valid");
        GatewayConfigResponse::success()
    };

    let resp_bytes = serde_json::to_vec(&response)?;

    debug!("sending response to config request: '{:?}'", resp_bytes);
    send.write_all(&resp_bytes).await?;
    send.finish()?;

    if response.success {
        Ok(config)
    } else {
        Err(anyhow::anyhow!(response.error_message.unwrap_or_default()))
    }
}

async fn run_gateway(bind_addr: SocketAddr, shutdown: CancellationToken) -> Result<()> {
    let (endpoint, _cert) = make_gateway_endpoint(bind_addr)
        .map_err(|e| anyhow::anyhow!("failed to create endpoint: {e}"))?;

    info!("listening for proxies on {}/quic", bind_addr);

    let mut tasks = JoinSet::new();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("shutdown received");
                break;
            }

            incoming = endpoint.accept() => {
                let Some(connecting) = incoming else {
                    break;
                };

                let shutdown = shutdown.clone();

                tasks.spawn(async move {
                    match connecting.await {
                        Ok(connection) => {
                            info!("connection from {}", connection.remote_address());

                            let config = match receive_configuration_from_proxy(connection.clone()).await {
                                Ok(c) => c,
                                Err(e) => {
                                    warn!("config request from proxy was rejected: {e}");
                                    return;
                                }
                            };

                            let addr = SocketAddr::new(
                                IpAddr::V4(config.expose_addr),
                                config.expose_port,
                            );

                            if config.protocol == Protocol::Tcp {
                                let listener = match TcpListener::bind(addr).await {
                                    Ok(l) => l,
                                    Err(e) => {
                                        error!("bind failed {}: {e}", addr);
                                        return;
                                    }
                                };

                                info!("listening on {}/tcp", addr);

                                if let Err(e) = proxy_tcp_stream(
                                    connection,
                                    listener,
                                    shutdown,
                                ).await {
                                    error!("tcp proxy error: {e:?}");
                                }
                            } else {
                                let listener = match UdpSocket::bind(addr).await {
                                    Ok(l) => l,
                                    Err(e) => {
                                        error!("bind failed {}: {e}", addr);
                                        return;
                                    }
                                };

                                info!("listening on {}/udp", addr);

                                if let Err(e) = proxy_udp_stream(
                                    connection,
                                    listener,
                                    shutdown,
                                ).await {
                                    error!("udp proxy error: {e:?}");
                                }
                            }
                        }

                        Err(e) => {
                            error!("connection failed: {e}");
                        }
                    }
                });
            }
        }
    }

    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("task error: {e:?}");
        }
    }

    endpoint.wait_idle().await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Parse arguments
    let args = shared::Args::parse_args();
    let stdout_logging_level_filter = match shared::logging::stdout_log_level_filter_from_arguments(
        args.quiet,
        args.verbose,
        args.debug,
    ) {
        Ok(level) => level,
        Err(err) => {
            eprintln!("Error: {err}");
            LevelFilter::Warn
        }
    };
    let config = shared::config::parse_gateway_config(&args.config);

    // Enable logging
    if let Some(logging_config) = config.logging {
        shared::logging::init(
            stdout_logging_level_filter,
            Some(Path::new(&logging_config.log_file)),
            logging_config.log_level,
        )
        .unwrap();
    } else {
        shared::logging::init(stdout_logging_level_filter, None, None).unwrap();
    }

    // Setup networking
    let bind_socket = SocketAddr::new(
        IpAddr::V4(config.gateway.bind_addr),
        config.gateway.bind_port,
    );

    // Setup healthchecks
    let hc_client = healthchecks::client_build();
    let hc_config = config.healthchecks;

    //
    let shutdown = CancellationToken::new();
    let shutdown_clone = shutdown.clone();
    tokio::spawn(async move {
        let _ = signal::ctrl_c().await;
        info!("ctrl+c received");
        shutdown_clone.cancel();
    });

    let heartbeat = healthchecks::spawn_heartbeat(hc_client.clone(), hc_config.clone(), shutdown.clone());

    let result= run_gateway(bind_socket, shutdown.clone()).await;

    //shutdown heartbeat before sending final ping
    shutdown.cancel();
    let _ = heartbeat.await;

    match &result {
        Ok(()) => {
            healthchecks::ping(&hc_client, hc_config.as_ref(), Ping::Log, Some("gateway stopped")).await
        }
        Err(e) => {
            let msg = format!("gateway failed: {e:#}");
            healthchecks::ping(&hc_client, hc_config.as_ref(), Ping::Fail, Some(&msg)).await
        }
    }

    result?;
    Ok(())
}
