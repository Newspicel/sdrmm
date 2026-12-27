use std::{collections::HashMap, net::IpAddr, sync::Arc};

use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use sdrmm_wire::valid_sql_identifier;
use serde_json::Value;
use tokio_postgres::{
    Client, Config,
    config::{Host, SslMode},
};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::{Delivery, DeliveryError, REQUEST_TIMEOUT};

pub(super) struct PostgresTarget<'a> {
    pub url: &'a str,
    pub table: &'a str,
    pub username: &'a str,
    pub password: &'a str,
}

struct Open {
    settings: [String; 4],
    client: Client,
}

#[derive(Default)]
pub(super) struct Connections {
    open: HashMap<String, Open>,
}

impl Connections {
    pub(super) async fn insert(
        &mut self,
        node: &str,
        settings: &PostgresTarget<'_>,
        batch: &[Delivery],
    ) -> Result<(), DeliveryError> {
        let client = self.client(node, settings).await?;
        let inserted =
            tokio::time::timeout(REQUEST_TIMEOUT, insert_rows(client, settings.table, batch))
                .await
                .unwrap_or_else(|_| {
                    Err(DeliveryError::Transient(
                        "Postgres did not finish the insert in time".to_owned(),
                    ))
                });
        if inserted.is_err() {
            self.open.remove(node);
        }
        inserted
    }

    async fn client(
        &mut self,
        node: &str,
        settings: &PostgresTarget<'_>,
    ) -> Result<&Client, DeliveryError> {
        let wanted = [
            settings.url,
            settings.table,
            settings.username,
            settings.password,
        ]
        .map(str::to_owned);
        let reusable = self
            .open
            .get(node)
            .is_some_and(|open| open.settings == wanted && !open.client.is_closed());
        if !reusable {
            let client = tokio::time::timeout(REQUEST_TIMEOUT, connect(settings))
                .await
                .unwrap_or_else(|_| {
                    Err(DeliveryError::Transient(
                        "Postgres did not answer in time".to_owned(),
                    ))
                })?;
            self.open.insert(
                node.to_owned(),
                Open {
                    settings: wanted,
                    client,
                },
            );
        }
        self.open
            .get(node)
            .map(|open| &open.client)
            .ok_or_else(|| DeliveryError::Failed("Postgres connection vanished".to_owned()))
    }
}

/// The classes of errors a server gives while it is down, full, busy or going away.
const PASSING: [&str; 5] = ["08", "40", "53", "57", "58"];

/// An error that names no SQL state came from the connection, not from the server.
fn refused(what: &str, error: &tokio_postgres::Error) -> DeliveryError {
    let passing = error
        .code()
        .is_none_or(|state| PASSING.iter().any(|class| state.code().starts_with(class)));
    let message = format!("{what}: {error}");
    if passing {
        DeliveryError::Transient(message)
    } else {
        DeliveryError::Failed(message)
    }
}

async fn connect(target: &PostgresTarget<'_>) -> Result<Client, DeliveryError> {
    if !valid_sql_identifier(target.table) {
        return Err(DeliveryError::Failed(format!(
            "Postgres table {:?} is not a plain lowercase name",
            target.table
        )));
    }
    let config = config(target)?;
    let (client, connection) = config
        .connect(tls()?)
        .await
        .map_err(|error| refused("Postgres connect", &error))?;
    crate::supervise::detach("Postgres connection", async move {
        if let Err(error) = connection.await {
            tracing::error!(%error, "Postgres output connection closed");
        }
    });
    client
        .batch_execute(&create_table(target.table))
        .await
        .map_err(|error| refused("Postgres table setup", &error))?;
    Ok(client)
}

pub(super) fn config(target: &PostgresTarget<'_>) -> Result<Config, DeliveryError> {
    let mut config: Config = target
        .url
        .parse()
        .map_err(|error| DeliveryError::Failed(format!("Postgres URL: {error}")))?;
    config
        .user(target.username)
        .application_name("sdrmm")
        .connect_timeout(REQUEST_TIMEOUT);
    if !target.password.is_empty() {
        config.password(target.password);
    }
    if !target.url.to_ascii_lowercase().contains("sslmode") && !on_this_host(&config) {
        config.ssl_mode(SslMode::Require);
    }
    Ok(config)
}

/// Whether every server is on this machine. Any other one must speak TLS unless the URL names an
/// `sslmode`: the default `prefer` sends the password in the clear once TLS is stripped.
fn on_this_host(config: &Config) -> bool {
    let named = config.get_hosts().iter().all(|host| match host {
        Host::Tcp(name) => {
            name.eq_ignore_ascii_case("localhost")
                || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
        #[cfg(unix)]
        Host::Unix(_) => true,
    });
    named && config.get_hostaddrs().iter().all(IpAddr::is_loopback)
}

fn tls() -> Result<MakeRustlsConnect, DeliveryError> {
    let config = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .and_then(BuilderVerifierExt::with_platform_verifier)
    .map_err(|error| DeliveryError::Failed(format!("Postgres TLS: {error}")))?
    .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

pub(super) fn create_table(table: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {table} (
            id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            at timestamptz NOT NULL,
            output text NOT NULL,
            kind text NOT NULL,
            device_set bigint NOT NULL,
            channel bigint NOT NULL,
            freq_hz double precision NOT NULL,
            station text,
            summary text NOT NULL,
            record jsonb NOT NULL
        );
        CREATE INDEX IF NOT EXISTS {table}_kind_at ON {table} (kind, at);"
    )
}

pub(super) fn insert_statement(table: &str) -> String {
    format!(
        "INSERT INTO {table} (at, output, kind, device_set, channel, freq_hz, station, summary, record)
         SELECT at::timestamptz, output, kind, device_set, channel, freq_hz, station, summary, record::jsonb
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::int8[], $5::int8[], $6::float8[],
                     $7::text[], $8::text[], $9::text[])
              AS rows (at, output, kind, device_set, channel, freq_hz, station, summary, record)"
    )
}

#[derive(Default)]
pub(super) struct Columns {
    pub at: Vec<String>,
    pub output: Vec<String>,
    pub kind: Vec<String>,
    pub device_set: Vec<i64>,
    pub channel: Vec<i64>,
    pub freq_hz: Vec<f64>,
    pub station: Vec<Option<String>>,
    pub summary: Vec<String>,
    pub record: Vec<String>,
}

/// Postgres takes no NUL in `text` or `jsonb`, and one off the air would refuse its whole batch.
fn storable(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

fn storable_json(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(storable(text)),
        Value::Array(items) => items.iter().map(storable_json).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (storable(name), storable_json(value)))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

pub(super) fn columns(batch: &[Delivery]) -> Columns {
    let mut columns = Columns::default();
    for delivery in batch {
        let facts = &delivery.message.facts;
        columns.at.push(facts.at.clone());
        columns.output.push(delivery.node.clone());
        columns.kind.push(facts.kind.clone());
        columns.device_set.push(i64::from(facts.device_set));
        columns.channel.push(i64::from(facts.channel));
        columns.freq_hz.push(facts.freq_hz);
        columns.station.push(facts.station.as_deref().map(storable));
        columns.summary.push(storable(&facts.summary));
        columns
            .record
            .push(storable_json(&facts.record).to_string());
    }
    columns
}

async fn insert_rows(
    client: &Client,
    table: &str,
    batch: &[Delivery],
) -> Result<(), DeliveryError> {
    let columns = columns(batch);
    let inserted = client
        .execute(
            &insert_statement(table),
            &[
                &columns.at,
                &columns.output,
                &columns.kind,
                &columns.device_set,
                &columns.channel,
                &columns.freq_hz,
                &columns.station,
                &columns.summary,
                &columns.record,
            ],
        )
        .await
        .map_err(|error| refused("Postgres insert", &error))?;
    if inserted == batch.len() as u64 {
        Ok(())
    } else {
        Err(DeliveryError::Failed(format!(
            "Postgres stored {inserted} of {} events",
            batch.len()
        )))
    }
}
