//! Map RPC failures to local text. Transport errors may include proxy credentials.
use grammers_client::{InvocationError, SignInError};

pub(super) fn rpc(error: &InvocationError, fallback: &'static str) -> String {
    gtk::glib::g_debug!("Gnomegram", "{}", fallback);
    if let InvocationError::Rpc(rpc) = error
        && rpc.code == 420
        && let Some(seconds) = rpc.value
    {
        return format!("Telegram ограничил частоту запросов. Повторите через {seconds} с.");
    }
    fallback.into()
}

pub(super) fn login(error: &SignInError) -> String {
    match error {
        SignInError::Other(e) => rpc(e, "Не удалось войти в Telegram"),
        SignInError::InvalidCode => "Неверный код подтверждения".into(),
        SignInError::InvalidPassword(_) => "Неверный пароль двухэтапной проверки".into(),
        SignInError::SignUpRequired => {
            "Сначала зарегистрируйтесь в официальном клиенте Telegram".into()
        }
        SignInError::PasswordRequired(_) => "Введите пароль двухэтапной проверки".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::tl;
    #[test]
    fn only_wait_duration_reaches_ui() {
        let error = |code, name: &str| {
            InvocationError::Rpc(
                tl::types::RpcError {
                    error_code: code,
                    error_message: name.into(),
                }
                .into(),
            )
        };
        assert_eq!(rpc(&error(400, "PRIVATE"), "Ошибка"), "Ошибка");
        assert!(rpc(&error(420, "FLOOD_WAIT_72"), "Ошибка").contains("72 с"));
        let cmd = super::super::TgCommand::SubmitPassword {
            password: "private".into(),
        };
        assert_eq!(format!("{cmd:?}"), "TgCommand(***)");
    }
}
