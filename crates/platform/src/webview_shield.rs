//! Puts the privacy shield in front of a WebView2 page's own requests, including its frames,
//! beacons and workers. Attach before the first navigation, or that request is missed.
#![allow(unsafe_code)]
use webview2_com::{
	Microsoft::Web::WebView2::Win32::{
		COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
		ICoreWebView2_22, ICoreWebView2Environment, ICoreWebView2WebResourceRequestedEventArgs,
	},
	WebResourceRequestedEventHandler, take_pwstr,
};
use webview2_windows_core::{HSTRING, Interface, PWSTR, Result};
use wry::{WebView, WebViewExtWindows};

/// `local` is an address the app serves to the page itself, which is not a request.
pub fn attach(view: &WebView, local: Option<&'static str>) -> Result<()> {
	let webview = view.webview();
	let environment = view.environment();
	let every = HSTRING::from("*");
	let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| match args {
		Some(args) => decide(&environment, &args, local),
		None => Ok(()),
	}));
	let mut token = 0;
	// SAFETY: called on the UI thread that created the view; every argument outlives its call.
	unsafe {
		// Older runtimes cover the page and its frames, but not its workers.
		match webview.cast::<ICoreWebView2_22>() {
			Ok(webview) => webview.AddWebResourceRequestedFilterWithRequestSourceKinds(
				&every,
				COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
				COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
			)?,
			Err(_) => {
				webview
					.AddWebResourceRequestedFilter(&every, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
			}
		}
		webview.add_WebResourceRequested(&handler, &mut token)
	}
}

fn decide(
	environment: &ICoreWebView2Environment,
	args: &ICoreWebView2WebResourceRequestedEventArgs,
	local: Option<&str>,
) -> Result<()> {
	let (mut method, mut uri) = (PWSTR::null(), PWSTR::null());
	// SAFETY: WebView2 calls this on the UI thread with live arguments; `take_pwstr` frees the
	// strings it allocated.
	let (method, uri) = unsafe {
		let request = args.Request()?;
		request.Method(&mut method)?;
		request.Uri(&mut uri)?;
		(take_pwstr(method), take_pwstr(uri))
	};
	if local == Some(uri.as_str()) {
		return Ok(());
	}
	let Ok(url) = url::Url::parse(&uri) else {
		return Ok(());
	};
	let Some(host) = url.host_str() else {
		return Ok(());
	};
	if client_core::shield::check(&method, host, url.path()).is_err() {
		// SAFETY: as above; a response set here is returned to the page without any request.
		unsafe {
			let response = environment.CreateWebResourceResponse(
				None,
				403,
				&HSTRING::from("Blocked"),
				&HSTRING::new(),
			)?;
			args.SetResponse(&response)?;
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::{
		io::{Read, Write},
		sync::{Arc, Mutex},
		time::{Duration, Instant},
	};
	use winit::platform::{
		pump_events::EventLoopExtPumpEvents, windows::EventLoopBuilderExtWindows,
	};

	const PAGE: &str = "<script>
		fetch('/shield-blocked-fetch').catch(() => {});
		navigator.sendBeacon('/shield-blocked-beacon', 'x');
		new Image().src = '/shield-blocked-image';
		new Worker('/worker.js');
	</script>";
	const WORKER: &str =
		"fetch('/shield-blocked-worker').catch(() => {}).then(() => fetch('/done'));";

	/// A page on a local server reaches it only for what the rules allow.
	#[test]
	#[ignore = "opens a hidden WebView2 window"]
	fn blocked_page_requests_never_leave_the_webview() {
		let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
		let origin = format!("http://{}", server.local_addr().unwrap());
		let seen = Arc::new(Mutex::new(Vec::new()));
		let record = seen.clone();
		std::thread::spawn(move || {
			for mut stream in server.incoming().flatten() {
				let mut request = [0; 4096];
				let length = stream.read(&mut request).unwrap_or(0);
				let request = String::from_utf8_lossy(&request[..length]);
				let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
				let (kind, body) = match path.as_str() {
					"/" => ("text/html", PAGE),
					"/worker.js" => ("text/javascript", WORKER),
					_ => ("text/plain", ""),
				};
				record.lock().unwrap().push(path);
				let _ = write!(
					stream,
					"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
					body.len()
				);
			}
		});

		let mut settings = model::Shield::default();
		settings.add("/shield-blocked").unwrap();
		client_core::shield::configure(&settings);
		let mut events = winit::event_loop::EventLoop::builder()
			.with_any_thread(true)
			.build()
			.unwrap();
		#[allow(deprecated)]
		let window = events
			.create_window(winit::window::Window::default_attributes().with_visible(false))
			.unwrap();
		let view = wry::WebViewBuilder::new()
			.with_incognito(true)
			.build_as_child(&window)
			.unwrap();
		super::attach(&view, None).unwrap();
		view.load_url(&origin).unwrap();

		let deadline = Instant::now() + Duration::from_secs(20);
		#[allow(deprecated)]
		while Instant::now() < deadline && !seen.lock().unwrap().iter().any(|path| path == "/done")
		{
			events.pump_events(Some(Duration::from_millis(20)), |_, _| {});
		}
		let seen = seen.lock().unwrap();
		assert!(seen.iter().any(|path| path == "/done"), "{seen:?}");
		assert!(
			!seen.iter().any(|path| path.contains("shield-blocked")),
			"{seen:?}"
		);
		let blocked = client_core::shield::recent()
			.into_iter()
			.filter(|entry| entry.outcome == client_core::shield::Outcome::Blocked)
			.map(|entry| entry.path)
			.collect::<Vec<_>>();
		for part in ["fetch", "beacon", "image", "worker"] {
			assert!(
				blocked.contains(&format!("/shield-blocked-{part}")),
				"{part}: {blocked:?}"
			);
		}
	}
}
