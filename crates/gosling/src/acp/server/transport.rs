//! ACP byte-stream, HTTP connection, EOF, and stdio transport wiring.
//!
//! Maintainers: preserve protocol negotiation and connection shutdown behavior here.
//! Clients: public transport types and functions retain their compatibility facade paths.

use super::*;

pub struct GoslingAcpHandler {
    pub agent: Arc<GoslingAcpAgent>,
}

pub(super) fn negotiate_protocol_version(
    requested: ProtocolVersion,
) -> Result<ProtocolVersion, agent_client_protocol::Error> {
    if requested != ProtocolVersion::LATEST {
        // The ACP schema deserializes every string protocolVersion as legacy
        // version 0, so the original value is no longer available here.
        let legacy_note = if requested == ProtocolVersion::V0 {
            " (numeric 0 or a legacy string protocolVersion; send the number 1)"
        } else {
            ""
        };
        return Err(agent_client_protocol::Error::invalid_params().data(format!(
            "Unsupported ACP protocol version {requested}{legacy_note}; expected {}",
            ProtocolVersion::LATEST
        )));
    }
    Ok(ProtocolVersion::LATEST)
}

pub(super) struct EofAwareReader<R> {
    inner: R,
    eof_sender: Option<oneshot::Sender<()>>,
}

impl<R> EofAwareReader<R> {
    pub(super) fn new(inner: R, eof_sender: oneshot::Sender<()>) -> Self {
        Self {
            inner,
            eof_sender: Some(eof_sender),
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for EofAwareReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<std::io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_read(cx, buffer);
        if matches!(result, Poll::Ready(Ok(0))) {
            if let Some(sender) = self.eof_sender.take() {
                let _ = sender.send(());
            }
        }
        result
    }
}

pub(super) async fn finish_connection_on_eof<F>(
    connection: F,
    eof_receiver: oneshot::Receiver<()>,
) -> Result<()>
where
    F: std::future::Future<Output = Result<(), agent_client_protocol::Error>>,
{
    match select(Box::pin(connection), Box::pin(eof_receiver)).await {
        Either::Left((result, _)) => result?,
        Either::Right((Ok(()), connection)) => {
            if let Ok(result) =
                tokio::time::timeout(std::time::Duration::from_secs(1), connection).await
            {
                result?;
            }
        }
        Either::Right((Err(_), connection)) => connection.await?,
    }
    Ok(())
}

pub fn serve<R, W>(
    agent: Arc<GoslingAcpAgent>,
    read: R,
    write: W,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
where
    R: futures::AsyncRead + Unpin + Send + 'static,
    W: futures::AsyncWrite + Unpin + Send + 'static,
{
    let runtime_paths = agent.runtime_paths.clone();
    Box::pin(Paths::scope(runtime_paths, async move {
        let handler = GoslingAcpHandler { agent };
        let (eof_sender, eof_receiver) = oneshot::channel();
        let read = EofAwareReader::new(read, eof_sender);

        let connection = SacpAgent
            .builder()
            .name("gosling-acp")
            .with_handler(handler)
            .connect_to(ByteStreams::new(write, read));

        finish_connection_on_eof(connection, eof_receiver).await
    }))
}

/// A lazily-initialized agent connection used by the HTTP/WebSocket transport.
///
/// The `agent-client-protocol-http` server takes a synchronous factory that
/// yields a [`ConnectTo<Client>`] per connection, but creating a gosling agent is
/// async. Agent creation is therefore deferred into [`ConnectTo::connect_to`],
/// which runs as the connection's serving future.
pub struct GoslingAgentConnection {
    server: Arc<crate::acp::server_factory::AcpServer>,
    control: Arc<AgentConnectionControl>,
}

impl GoslingAgentConnection {
    pub fn new(server: Arc<crate::acp::server_factory::AcpServer>) -> Self {
        Self::with_control(server, Arc::default())
    }

    pub(crate) fn with_control(
        server: Arc<crate::acp::server_factory::AcpServer>,
        control: Arc<AgentConnectionControl>,
    ) -> Self {
        Self { server, control }
    }
}

/// Lets the HTTP transport see whether a connection's agent is running a
/// prompt, and end a connection its client abandoned. Ending the serving
/// future is how the upstream registry learns a connection is gone: it then
/// drops the connection and closes its streams.
#[derive(Default)]
pub(crate) struct AgentConnectionControl {
    agent: std::sync::OnceLock<std::sync::Weak<GoslingAcpAgent>>,
    close: CancellationToken,
}

impl AgentConnectionControl {
    pub(crate) fn is_running_prompt(&self) -> bool {
        self.agent
            .get()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|agent| agent.has_active_prompt_runs())
    }

    pub(crate) fn close(&self) {
        self.close.cancel();
    }
}

impl agent_client_protocol::ConnectTo<Client> for GoslingAgentConnection {
    async fn connect_to(
        self,
        client: impl agent_client_protocol::ConnectTo<SacpAgent>,
    ) -> std::result::Result<(), agent_client_protocol::Error> {
        Paths::scope(self.server.runtime_paths(), async move {
            let agent = self.server.create_agent().await.internal_err()?;
            let _ = self.control.agent.set(Arc::downgrade(&agent));
            let handler = GoslingAcpHandler { agent };
            let serve = SacpAgent
                .builder()
                .name("gosling-acp")
                .with_handler(handler)
                .connect_to(client);
            tokio::select! {
                // A request that raced the close is dropped unhandled rather than
                // started on a connection that is going away.
                biased;
                () = self.control.close.cancelled() => Ok(()),
                result = serve => result,
            }
        })
        .await
    }
}

pub async fn run(builtins: Vec<String>) -> Result<()> {
    info!("listening on stdio");

    let outgoing = tokio::io::stdout().compat_write();
    let incoming = tokio::io::stdin().compat();

    let server = crate::acp::server_factory::AcpServer::new(
        crate::acp::server_factory::AcpServerFactoryConfig {
            builtins,
            state_dir: Paths::state_dir(),
            data_dir: Paths::data_dir(),
            platform_data_dir: Paths::data_dir(),
            config_dir: Paths::config_dir(),
            gosling_platform: GoslingPlatform::GoslingCli,
            additional_source_roots: Vec::new(),
            shell_runtime: Default::default(),
        },
    );
    let agent = server.create_agent().await?;
    let result = serve(agent, incoming, outgoing).await;
    server.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::server_factory::{AcpServer, AcpServerFactoryConfig};

    #[test]
    fn http_connection_uses_server_paths_and_limits_config_reads() {
        // Debug builds need the same 8 MiB stack the CLI gives its ACP workers.
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(check_server_paths_and_config_reads())
            })
            .unwrap()
            .join()
            .unwrap();
    }

    async fn check_server_paths_and_config_reads() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join(CONFIG_YAML_NAME),
            "ACP_FIXTURE_VALUE: scoped\nGOSLING_DISABLE_KEYRING: true\n",
        )
        .unwrap();
        std::fs::write(
            config_dir.join("secrets.yaml"),
            "ACP_FIXTURE_SECRET: test-private-value\n",
        )
        .unwrap();
        let server = Arc::new(AcpServer::new(AcpServerFactoryConfig {
            builtins: vec![],
            state_dir: root.path().join("state"),
            data_dir: root.path().join("data"),
            platform_data_dir: root.path().join("data"),
            config_dir,
            gosling_platform: GoslingPlatform::GoslingCli,
            additional_source_roots: vec![],
            shell_runtime: Default::default(),
        }));
        let outside = root.path().join("outside");
        let caller_paths = RuntimePaths::new(
            outside.join("config"),
            outside.join("data"),
            outside.join("state"),
        );
        Paths::scope(
            caller_paths,
            Client.builder().connect_with(
                GoslingAgentConnection::new(server.clone()),
                async move |cx: ConnectionTo<SacpAgent>| {
                    cx.send_request(InitializeRequest::new(ProtocolVersion::LATEST))
                        .block_task()
                        .await?;
                    for (key, is_secret, expected) in [
                        ("ACP_FIXTURE_VALUE", false, serde_json::json!("scoped")),
                        ("ACP_FIXTURE_SECRET", true, serde_json::json!("test***")),
                        ("ACP_FIXTURE_SECRET", false, serde_json::Value::Null),
                        ("path", false, serde_json::Value::Null),
                    ] {
                        let read = cx
                            .send_request(ConfigReadRequest {
                                key: key.into(),
                                is_secret,
                            })
                            .block_task()
                            .await?;
                        assert!(read.value == expected, "unexpected config result for {key}");
                    }
                    Ok(())
                },
            ),
        )
        .await
        .unwrap();
        server.shutdown().await;
    }
}
