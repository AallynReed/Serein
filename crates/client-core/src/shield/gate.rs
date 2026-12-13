//! Puts the shield in front of every `wreq` client.
use super::{Blocked, check};
use std::{
	future::Future,
	pin::Pin,
	task::{Context, Poll},
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The only way Serein creates an HTTP client. Each request is checked once: the client does
/// not follow redirects unless its caller sets a policy, which must then call [`check`] too.
#[allow(clippy::disallowed_methods)]
pub fn builder() -> wreq::ClientBuilder {
	wreq::Client::builder().layer(Gate)
}

/// Whether a request failed because a rule refused it, so it must not be reported as a
/// network problem or tried again.
pub fn was_blocked(error: &wreq::Error) -> bool {
	let mut source = std::error::Error::source(error);
	while let Some(error) = source {
		if error.is::<Blocked>() {
			return true;
		}
		source = error.source();
	}
	false
}

#[derive(Clone)]
struct Gate;
impl<S> tower_layer::Layer<S> for Gate {
	type Service = Gated<S>;
	fn layer(&self, inner: S) -> Self::Service {
		Gated(inner)
	}
}

#[derive(Clone)]
struct Gated<S>(S);
impl<S, B, R> tower_service::Service<http::Request<B>> for Gated<S>
where
	S: tower_service::Service<http::Request<B>, Response = http::Response<R>, Error = BoxError>,
	S::Future: Send + 'static,
{
	type Response = S::Response;
	type Error = BoxError;
	type Future = Pin<Box<dyn Future<Output = Result<Self::Response, BoxError>> + Send>>;

	fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
		self.0.poll_ready(context)
	}

	fn call(&mut self, request: http::Request<B>) -> Self::Future {
		let uri = request.uri();
		let sent = check(
			request.method().as_str(),
			uri.host().unwrap_or_default(),
			uri.path(),
		)
		.map(|ticket| (ticket, self.0.call(request)));
		Box::pin(async move {
			let (ticket, response) = sent?;
			let response = response.await;
			ticket.finish(
				response
					.as_ref()
					.ok()
					.map(|response| response.status().as_u16()),
			);
			response
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use tokio::io::{AsyncReadExt, AsyncWriteExt};

	#[tokio::test]
	async fn blocked_requests_never_reach_the_network() {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = listener.local_addr().unwrap().port();
		// Every host resolves to the local listener, so an ungated request would connect.
		let client = builder()
			.no_proxy()
			.resolve_to_addrs(
				"shield-gate.sentry.io",
				[std::net::SocketAddr::from(([127, 0, 0, 1], port))],
			)
			.build()
			.unwrap();
		let error = client
			.get(format!("http://shield-gate.sentry.io:{port}/api/1/store/"))
			.send()
			.await
			.unwrap_err();
		assert!(was_blocked(&error));
		assert!(
			tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
				.await
				.is_err()
		);

		let server = tokio::spawn(async move {
			let (mut stream, _) = listener.accept().await.unwrap();
			let _ = stream.read(&mut [0; 1024]).await.unwrap();
			stream
				.write_all(b"HTTP/1.1 418 X\r\nContent-Length: 0\r\n\r\n")
				.await
				.unwrap();
		});
		let path = "/shield-gate-allowed";
		let response = client
			.get(format!("http://127.0.0.1:{port}{path}?token=1"))
			.send()
			.await
			.unwrap();
		assert_eq!(response.status().as_u16(), 418);
		server.await.unwrap();

		let unreachable = client
			.get("http://127.0.0.1:1/shield-gate-refused")
			.send()
			.await
			.unwrap_err();
		assert!(!was_blocked(&unreachable));
	}
}
