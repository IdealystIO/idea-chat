# Sending mail over SMTP

`CHAT_MAILER` picks how signup codes leave the server: `log` (default,
print), `ses`, or `smtp`. With `smtp`, these four variables configure the
provider (see `crates/chat-server/src/smtp.rs`):

| Variable | Meaning |
| --- | --- |
| `CHAT_SMTP_HOST` | Server to connect to. Default `smtp.gmail.com`. |
| `CHAT_SMTP_PORT` | Default 587 (STARTTLS); 465 means implicit TLS. |
| `CHAT_SMTP_USER` | Required: the account to log in as. |
| `CHAT_SMTP_PASSWORD_FILE` | Required: a file holding the app password, read and trimmed at start; never logged. |

For Gmail: create an app password at
<https://myaccount.google.com/ap-passwords>, put it in the file, and set
`CHAT_MAIL_FROM` to that address. A missing setting panics at startup
naming the variable, like the secrets do.
