//! Protect protocol errors that rmcp creates before or after the tool handler runs.
use crate::resolver::Resolver;
use rmcp::{
    ErrorData, RoleServer,
    model::{ClientJsonRpcMessage, JsonRpcMessage, RequestId, ServerJsonRpcMessage},
    transport::Transport,
};
use std::future::Future;

pub(super) struct Wire<T> {
    pub transport: T,
    pub resolver: Resolver,
}

impl<T: Transport<RoleServer>> Transport<RoleServer> for Wire<T> {
    type Error = T::Error;

    fn send(
        &mut self,
        mut message: ServerJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        match &mut message {
            JsonRpcMessage::Error(reply) => {
                let secrets = self.resolver.secrets();
                reply.error.message = secrets.scrub(&reply.error.message).into();
                if let Some(data) = &mut reply.error.data {
                    secrets.scrub_json(data);
                }
                if matches!(&reply.id, Some(RequestId::String(id)) if secrets.contains(id)) {
                    reply.id = None;
                }
            }
            JsonRpcMessage::Response(reply) => {
                if let RequestId::String(id) = &reply.id
                    && self.resolver.secrets().contains(id)
                {
                    // A request ID is echoed in the response, outside the tool payload.
                    message = JsonRpcMessage::error(
                        ErrorData::invalid_request(
                            "Request ID contained a protected credential.",
                            None,
                        ),
                        None,
                    );
                }
            }
            _ => {}
        }
        self.transport.send(message)
    }

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        self.transport.receive().await
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.transport.close().await
    }
}
