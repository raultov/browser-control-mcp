//! The stdio transport, with the input actions stamped in the order the
//! client sent them (#324, see `handler::arrivals`): the SDK reads the
//! messages in order but runs each in a task of its own, so this is the
//! last place that knows their order. Everything else is the SDK's
//! [`StdioTransport`].

use crate::handler::arrivals::Arrivals;
use async_trait::async_trait;
use rust_mcp_sdk::schema::{
    ClientMessage, ClientMessages, MessageFromServer, RequestId, ServerMessage, ServerMessages,
};
use rust_mcp_sdk::{
    IoStream, McpDispatch, MessageDispatcher, SessionId, StdioTransport, Transport,
    TransportDispatcher, TransportOptions, TransportResult,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

/// The SDK's stdio transport, whose incoming messages go through
/// [`Arrivals::stamp`] in the order they are read.
pub(crate) struct OrderedStdio {
    inner: StdioTransport<ClientMessage>,
    arrivals: Arc<Arrivals>,
    capacity: usize,
    /// The task that stamps and forwards the messages: aborted with the
    /// transport.
    forwarder: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl OrderedStdio {
    /// The server's stdio transport with `options`, stamping for
    /// `arrivals`.
    pub(crate) fn new(options: TransportOptions, arrivals: Arc<Arrivals>) -> TransportResult<Self> {
        let capacity = options.channel_capacity;
        Ok(Self {
            inner: StdioTransport::new(options)?,
            arrivals,
            capacity,
            forwarder: std::sync::Mutex::new(None),
        })
    }

    /// The SDK's transport, as a server's.
    fn inner(
        &self,
    ) -> &impl Transport<ClientMessages, MessageFromServer, ClientMessage, ServerMessages, ServerMessage>
    {
        &self.inner
    }
}

/// Stamps each message of `messages` (one, or a batch, in its order).
fn stamp_all(arrivals: &Arrivals, messages: &mut ClientMessages) {
    match messages {
        ClientMessages::Single(message) => arrivals.stamp(message),
        ClientMessages::Batch(batch) => batch.iter_mut().for_each(|m| arrivals.stamp(m)),
    }
}

/// Forwards `incoming` to a stream of `capacity`, stamping each message
/// on the way; the task ends with `incoming` or when the stream is dropped.
fn forward(
    mut incoming: ReceiverStream<ClientMessages>,
    arrivals: Arc<Arrivals>,
    capacity: usize,
) -> (ReceiverStream<ClientMessages>, JoinHandle<()>) {
    let (tx, rx) = tokio::sync::mpsc::channel(capacity.max(1));
    let task = tokio::spawn(async move {
        while let Some(mut messages) = incoming.next().await {
            stamp_all(&arrivals, &mut messages);
            if tx.send(messages).await.is_err() {
                break;
            }
        }
    });
    (ReceiverStream::new(rx), task)
}

#[async_trait]
impl Transport<ClientMessages, MessageFromServer, ClientMessage, ServerMessages, ServerMessage>
    for OrderedStdio
{
    async fn start(&self) -> TransportResult<ReceiverStream<ClientMessages>>
    where
        MessageDispatcher<ClientMessage>:
            McpDispatch<ClientMessages, ServerMessages, ClientMessage, ServerMessage>,
    {
        let incoming = self.inner().start().await?;
        let (stream, task) = forward(incoming, self.arrivals.clone(), self.capacity);
        let previous = self
            .forwarder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(task);
        if let Some(previous) = previous {
            previous.abort();
        }
        Ok(stream)
    }

    fn message_sender(&self) -> Arc<tokio::sync::RwLock<Option<MessageDispatcher<ClientMessage>>>> {
        self.inner().message_sender()
    }

    fn error_stream(&self) -> &tokio::sync::RwLock<Option<IoStream>> {
        self.inner().error_stream()
    }

    async fn shut_down(&self) -> TransportResult<()> {
        let task = self
            .forwarder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            task.abort();
        }
        self.inner().shut_down().await
    }

    async fn is_shut_down(&self) -> bool {
        self.inner().is_shut_down().await
    }

    async fn consume_string_payload(&self, payload: &str) -> TransportResult<()> {
        self.inner().consume_string_payload(payload).await
    }

    async fn pending_request_tx(
        &self,
        request_id: &RequestId,
    ) -> Option<oneshot::Sender<ClientMessage>> {
        self.inner().pending_request_tx(request_id).await
    }

    async fn keep_alive(
        &self,
        interval: Duration,
        disconnect_tx: oneshot::Sender<()>,
    ) -> TransportResult<JoinHandle<()>> {
        self.inner().keep_alive(interval, disconnect_tx).await
    }

    async fn session_id(&self) -> Option<SessionId> {
        self.inner().session_id().await
    }
}

#[async_trait]
impl McpDispatch<ClientMessages, ServerMessages, ClientMessage, ServerMessage> for OrderedStdio {
    async fn send_message(
        &self,
        message: ServerMessages,
        request_timeout: Option<Duration>,
    ) -> TransportResult<Option<ClientMessages>> {
        self.inner.send_message(message, request_timeout).await
    }

    async fn send(
        &self,
        message: ServerMessage,
        request_timeout: Option<Duration>,
    ) -> TransportResult<Option<ClientMessage>> {
        self.inner.send(message, request_timeout).await
    }

    async fn send_batch(
        &self,
        message: Vec<ServerMessage>,
        request_timeout: Option<Duration>,
    ) -> TransportResult<Option<Vec<ClientMessage>>> {
        self.inner.send_batch(message, request_timeout).await
    }

    async fn write_str(&self, payload: &str, skip_store: bool) -> TransportResult<()> {
        self.inner.write_str(payload, skip_store).await
    }
}

impl
    TransportDispatcher<
        ClientMessages,
        MessageFromServer,
        ClientMessage,
        ServerMessages,
        ServerMessage,
    > for OrderedStdio
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #324: the messages come out in the order they went in, the input
    /// actions stamped in that order, a batch's too.
    #[tokio::test]
    async fn messages_are_stamped_in_the_order_they_are_read() {
        // Given two clicks, then a batch of a read and a click
        let click = |i: u64| -> ClientMessage {
            serde_json::from_value(json!({"jsonrpc": "2.0", "id": i, "method": "tools/call",
                "params": {"name": "click_element", "arguments": {"selector": format!("#b{i}")}}}))
            .unwrap()
        };
        let read: ClientMessage = serde_json::from_value(json!({"jsonrpc": "2.0", "id": 9,
            "method": "tools/call", "params": {"name": "snapshot", "arguments": {}}}))
        .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        for messages in [
            ClientMessages::Single(click(0)),
            ClientMessages::Single(click(1)),
            ClientMessages::Batch(vec![read, click(2)]),
        ] {
            tx.send(messages).await.unwrap();
        }
        drop(tx);
        // When they are forwarded
        let arrivals = Arc::new(Arrivals::default());
        let (stream, task) = forward(ReceiverStream::new(rx), arrivals, 8);
        let out: Vec<ClientMessages> = stream.collect().await;
        task.await.unwrap();
        // Then each click carries the next stamp, and the read none
        let stamps: Vec<Option<u64>> = out
            .iter()
            .flat_map(|m| match m {
                ClientMessages::Single(m) => vec![m.clone()],
                ClientMessages::Batch(b) => b.clone(),
            })
            .map(|m| {
                let value = serde_json::to_value(&m).unwrap();
                value["params"]["arguments"]["browser-control-mcp:arrival"].as_u64()
            })
            .collect();
        assert_eq!(stamps, [Some(0), Some(1), None, Some(2)]);
    }
}
