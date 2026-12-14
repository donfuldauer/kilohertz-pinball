//! WebGPU scopes resolve on the event loop. Polling once preserves synchronous
//! validation on WebGL2 without ever waiting on the browser main thread.

#[cfg(any(test, target_arch = "wasm32"))]
fn poll_once<F: Future>(mut future: std::pin::Pin<&mut F>) -> std::task::Poll<F::Output> {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    future.as_mut().poll(&mut context)
}

#[cfg(target_arch = "wasm32")]
std::thread_local! {
    static ERRORS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Drain failures reported since the previous browser frame. On native
/// targets validation errors are returned directly to the call site.
pub fn take_deferred_scope_errors() -> Vec<String> {
    #[cfg(target_arch = "wasm32")]
    {
        ERRORS.take()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Vec::new()
    }
}

pub(crate) fn pop_scope(scope: wgpu::ErrorScopeGuard, label: &'static str) -> Option<wgpu::Error> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = label;
        pollster::block_on(scope.pop())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut result = Box::pin(scope.pop());
        if let std::task::Poll::Ready(error) = poll_once(result.as_mut()) {
            return error;
        }
        wasm_bindgen_futures::spawn_local(async move {
            if let Some(error) = result.await {
                ERRORS.with_borrow_mut(|errors| errors.push(format!("{label}: {error}")));
            }
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Poll;
    #[test]
    fn req_web_001_scope_reports_immediate_success_and_failure() {
        for result in [None, Some("bad binding")] {
            let mut f = std::future::ready(result);
            assert_eq!(poll_once(std::pin::Pin::new(&mut f)), Poll::Ready(result));
        }
    }
    #[test]
    fn req_web_001_scope_can_resume_after_the_browser_yields() {
        let mut polls = [Poll::Pending, Poll::Ready(Some("bad format"))].into_iter();
        let mut f = std::pin::pin!(std::future::poll_fn(|_| polls.next().unwrap()));
        assert_eq!(poll_once(f.as_mut()), Poll::Pending);
        assert_eq!(poll_once(f.as_mut()), Poll::Ready(Some("bad format")));
    }
}
