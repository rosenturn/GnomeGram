//! Handle login challenges only on the connection that issued them.
use super::*;
impl Worker {
    async fn authorized(&mut self) {
        self.login_token = None;
        self.password_token = None;
        if let Some(rx) = self.updates_rx.take() {
            self.updates_task = Some(self.spawn_updates_loop(rx));
        }
        let _ = self.ev_tx.send(TgEvent::Authorized).await;
    }

    pub(super) async fn check_authorization(&mut self, proxy: bool, seconds: u64) {
        let event = match timeout(Duration::from_secs(seconds), self.client.is_authorized()).await {
            Ok(Ok(true)) => return self.authorized().await,
            Ok(Ok(false)) => TgEvent::NeedPhone,
            _ => TgEvent::ConnectionFailed { proxy },
        };
        let _ = self.ev_tx.send(event).await;
    }

    pub(super) async fn reconnect(&mut self, proxy_url: Option<String>) {
        self.login_token = None;
        self.password_token = None;
        for task in [
            &mut self.active_load_task,
            &mut self.older_load_task,
            &mut self.search_task,
            &mut self.updates_task,
        ] {
            if let Some(handle) = task.take() {
                handle.abort();
            }
        }
        self.runner_task.abort();
        let using_proxy = proxy_url.is_some();
        (self.client, self.runner_task, self.updates_rx) = build_client(
            &self.session,
            self.credentials.api_id,
            normalize_proxy(proxy_url),
        );
        self.check_authorization(using_proxy, 10).await;
    }

    pub(super) async fn request_code(&mut self, phone: String) {
        self.login_token = None;
        self.password_token = None;

        match timeout(
            Duration::from_secs(15),
            self.client
                .request_login_code(&phone, &self.credentials.api_hash),
        )
        .await
        {
            Ok(Ok(token)) => {
                self.login_token = Some(token);
                let _ = self.ev_tx.send(TgEvent::NeedCode).await;
            }
            Ok(Err(e)) => {
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error(errors::rpc(&e, "Не удалось запросить код")))
                    .await;
            }
            Err(_) => {
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error(
                        "Таймаут соединения. Настройте SOCKS5 через кнопку настроек.".into(),
                    ))
                    .await;
            }
        }
    }

    pub(super) async fn submit_code(&mut self, code: String) {
        let Some(token) = self.login_token.as_ref() else {
            return;
        };
        match timeout(Duration::from_secs(15), self.client.sign_in(token, &code)).await {
            Ok(Ok(_)) => self.authorized().await,
            Ok(Err(SignInError::PasswordRequired(pw_token))) => {
                self.login_token = None;
                let hint = display_name(pw_token.hint().unwrap_or("без подсказки"));
                self.password_token = Some(pw_token);
                let _ = self.ev_tx.send(TgEvent::NeedPassword { hint }).await;
            }
            Ok(Err(e)) => {
                let _ = self.ev_tx.send(TgEvent::Error(errors::login(&e))).await;
            }
            Err(_) => {
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error("Таймаут проверки кода".into()))
                    .await;
            }
        }
    }

    pub(super) async fn submit_password(&mut self, password: String) {
        let Some(pw_token) = self.password_token.take() else {
            let _ = self.ev_tx.send(TgEvent::NeedPhone).await;
            return;
        };
        match timeout(
            Duration::from_secs(15),
            self.client.check_password(pw_token, password),
        )
        .await
        {
            Ok(Ok(_)) => self.authorized().await,
            Ok(Err(SignInError::InvalidPassword(token))) => {
                self.password_token = Some(token);
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error(
                        "Неверный пароль двухэтапной проверки".into(),
                    ))
                    .await;
            }
            Ok(Err(e)) => {
                let _ = self.ev_tx.send(TgEvent::NeedPhone).await;
                let _ = self.ev_tx.send(TgEvent::Error(errors::login(&e))).await;
            }
            Err(_) => {
                let _ = self.ev_tx.send(TgEvent::NeedPhone).await;
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error("Таймаут проверки 2FA".into()))
                    .await;
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn socks_rejection_stops_authorization() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Respond only to the SOCKS greeting. No MTProto payload leaves the process.
    let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let proxy = normalize_proxy(Some(listener.local_addr().unwrap().to_string()));
    let session = Arc::new(SqliteSession::open(":memory:").await.unwrap());
    let (client, runner, _) = build_client(&session, std::process::id() as i32, proxy);
    let reject = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = [0; 3];
        stream.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello, [5, 1, 0]);
        stream.write_all(&[5, 0xff]).await.unwrap();
    };
    let result = timeout(Duration::from_secs(5), async {
        tokio::join!(reject, client.is_authorized()).1
    })
    .await;
    runner.abort();
    assert!(matches!(result, Ok(Err(_))));
}
