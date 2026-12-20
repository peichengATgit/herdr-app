//! Bind every mod callback to the session that loaded it. JavaScript timers
//! and promises may run after another window has become active.
use gpui_shell::{HostArguments, HostError, HostModule, HostResult};
use std::{future::Future, sync::Arc};

pub(super) struct ScopedModule {
    session: Arc<crate::session::Session>,
    module: HostModule,
}

impl ScopedModule {
    pub fn new(name: &str) -> Self {
        Self {
            session: crate::session::current(),
            module: HostModule::new(name),
        }
    }

    pub fn declarations(mut self, text: &str) -> Self {
        self.module = self.module.declarations(text);
        self
    }

    pub fn function(
        mut self,
        name: &str,
        body: impl Fn(&HostArguments) -> HostResult + 'static,
    ) -> Self {
        let session = self.session.clone();
        self.module = self.module.function(name, move |arguments| {
            let _session = session.enter();
            body(arguments)
        });
        self
    }

    pub fn async_function<F>(
        mut self,
        name: &str,
        body: impl Fn(&HostArguments) -> Result<F, HostError> + 'static,
    ) -> Self
    where
        F: Future<Output = HostResult> + Send + 'static,
    {
        let session = self.session.clone();
        self.module = self.module.async_function(name, move |arguments| {
            let _session = session.enter();
            Ok(session.clone().future(body(arguments)?))
        });
        self
    }

    pub fn finish(self) -> HostModule {
        self.module
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Session, current};
    use std::{
        collections::BTreeMap,
        path::PathBuf,
        task::{Context, Poll, Waker},
    };

    fn session(name: &str) -> Arc<Session> {
        Arc::new(Session::new(
            PathBuf::from(format!("/scratch/{name}")),
            BTreeMap::new(),
        ))
    }

    #[test]
    fn callbacks_use_the_owner_even_when_another_session_is_current() {
        let a = session("module-a");
        let b = session("module-b");
        let expected = a.app_home().to_string_lossy().into_owned();
        let module = {
            let _a = a.enter();
            ScopedModule::new("test")
                .function("home", |_| {
                    Ok(current().app_home().to_string_lossy().into_owned().into())
                })
                .async_function("later", |_| {
                    let home = current().app_home().to_path_buf();
                    let mut yielded = false;
                    Ok(std::future::poll_fn(move |_| {
                        assert_eq!(current().app_home(), home);
                        if !yielded {
                            yielded = true;
                            Poll::Pending
                        } else {
                            Poll::Ready(Ok(home.to_string_lossy().into_owned().into()))
                        }
                    }))
                })
                .finish()
        };
        let _b = b.enter();
        let arguments = HostArguments::new([]);
        assert_eq!(
            module.call("home", &arguments).unwrap().as_str(),
            Some(expected.as_str())
        );
        let mut future = module.begin("later", &arguments).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(current().app_home(), b.app_home());
        let Poll::Ready(Ok(value)) = future.as_mut().poll(&mut cx) else {
            panic!("promise did not finish")
        };
        assert_eq!(value.as_str(), Some(expected.as_str()));
        assert_eq!(current().app_home(), b.app_home());
    }
}
