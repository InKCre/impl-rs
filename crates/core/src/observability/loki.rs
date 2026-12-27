use super::*;
use reqwest::{
    Client,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) struct Loki {
    url: String,
    deployment: Uuid,
    client: SyncMutex<Option<Client>>,
    stop: watch::Sender<bool>,
}
pub(super) fn validate_url(value: &str) -> Result<()> {
    let url = url::Url::parse(value).map_err(|_| Error::Unavailable)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Unavailable);
    }
    Ok(())
}
pub(super) fn headers(values: &BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (key, value) in values {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| Error::Unavailable)?;
        if matches!(
            name.as_str(),
            "host" | "content-length" | "connection" | "transfer-encoding"
        ) {
            return Err(Error::Unavailable);
        }
        if headers
            .insert(
                name,
                HeaderValue::from_str(value).map_err(|_| Error::Unavailable)?,
            )
            .is_some()
        {
            return Err(Error::Unavailable);
        }
    }
    Ok(headers)
}
impl Loki {
    pub(super) fn new(
        url: String,
        deployment: Uuid,
        private_headers: &BTreeMap<String, String>,
    ) -> Result<Self> {
        validate_url(&url)?;
        let client = Client::builder()
            .default_headers(headers(private_headers)?)
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            url: url.trim_end_matches('/').into(),
            deployment,
            client: SyncMutex::new(Some(client)),
            stop: watch::channel(false).0,
        })
    }
    pub(super) async fn write(&self, records: Vec<Record>) -> Result<()> {
        self.until_closed(self.write_inner(records)).await
    }
    pub(super) async fn query(&self, query: Query) -> Result<Page> {
        self.until_closed(self.query_inner(query)).await
    }
    pub(super) fn close(&self) {
        self.stop.send_replace(true);
        self.client.lock().unwrap_or_else(|p| p.into_inner()).take();
    }
    fn client(&self) -> Result<Client> {
        self.client
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(Error::Unavailable)
    }
    async fn until_closed<T>(
        &self,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut stopped = self.stop.subscribe();
        if *stopped.borrow() {
            return Err(Error::Unavailable);
        }
        tokio::select! {
            biased;
            _=stopped.changed()=>Err(Error::Unavailable),
            result=operation=>result,
        }
    }
    async fn write_inner(&self, records: Vec<Record>) -> Result<()> {
        let mut values = Vec::with_capacity(records.len());
        for record in records {
            let job = record
                .attributes
                .get("inkcre.job.id")
                .or_else(|| record.attributes.get("job_id"))
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string())
                })
                .unwrap_or_default();
            let timestamp = record
                .timestamp
                .timestamp_nanos_opt()
                .map(|value| value.to_string())
                .ok_or(Error::Invalid)?;
            let projected = json!({
                "kind":record.kind,
                "severity":record.severity_number,
                "trace":record.trace_id.as_deref().unwrap_or(""),
                "peer":record.attributes.get("inkcre.peer.id").cloned().unwrap_or(json!("")),
                "job":job,
                "operation":record.attributes.get("inkcre.operation").cloned().unwrap_or(json!("")),
                "body":record.body,
                "record":record,
            });
            values.push(json!([timestamp, projected.to_string()]));
        }
        let payload = json!({"streams":[{
            "stream":{"service_name":"inkcre","deployment_id":self.deployment.to_string()},
            "values":values,
        }]});
        let response = self
            .client()?
            .post(format!("{}/loki/api/v1/push", self.url))
            .json(&payload)
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if !matches!(response.status().as_u16(), 200 | 204) {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
    async fn query_inner(&self, query: Query) -> Result<Page> {
        let mut selector = format!(
            "{{service_name=\"inkcre\",deployment_id={}}} | json",
            json!(self.deployment.to_string())
        );
        for (key, value) in [
            ("kind", query.kind.as_deref()),
            ("trace", query.trace_id.as_deref()),
            (
                "peer",
                query.peer_id.as_ref().map(Uuid::to_string).as_deref(),
            ),
            ("operation", query.operation.as_deref()),
        ] {
            if let Some(value) = value {
                selector.push_str(&format!(" | {key} = {}", json!(value)));
            }
        }
        if let Some(id) = query.job_id {
            selector.push_str(&format!(
                " | job = {} or trace = {}",
                json!(id.to_string()),
                json!(format!("job.{id}"))
            ));
        }
        if let Some(severity) = query.severity_min {
            selector.push_str(&format!(" | severity >= {severity}"));
        }
        if let Some(text) = query.text.as_ref().filter(|text| !text.is_empty()) {
            let mut escaped = String::new();
            for character in text.chars() {
                if ".^$*+?()[]{}\\|-".contains(character) {
                    escaped.push('\\')
                }
                escaped.push(character)
            }
            selector.push_str(&format!(
                " | body =~ {}",
                json!(format!("(?is).*{escaped}.*"))
            ));
        }
        let start = query.since.timestamp_nanos_opt().ok_or(Error::Invalid)?;
        let (end, consumed) = match query.cursor {
            None => (query.until.timestamp_nanos_opt().ok_or(Error::Invalid)?, 0),
            Some(Position::Loki {
                timestamp_ns,
                consumed,
            }) => {
                let stamp = timestamp_ns.parse::<i64>().map_err(|_| Error::Invalid)?;
                (
                    stamp
                        .checked_add(i64::from(consumed > 0))
                        .ok_or(Error::Invalid)?,
                    consumed,
                )
            }
            _ => return Err(Error::Invalid),
        };
        // Loki's end is exclusive. Only reopen the boundary nanosecond
        // when some of its records still belong to the next page.
        let mut size = query.limit as usize;
        let mut limit = size + 1;
        let (mut rows, skipped) = loop {
            let Some(mut batch) = self.read_range(&selector, start, end, limit).await? else {
                if size == 1 {
                    return Err(Error::Unavailable);
                }
                size /= 2;
                limit = size + 1;
                continue;
            };
            let skipped = batch
                .iter()
                .take(consumed)
                .take_while(|(stamp, _)| *stamp == end - 1)
                .count();
            let complete = batch.len() < limit;
            batch.drain(..skipped);
            // The server can return ties in different stream orders. Order
            // the full boundary group locally before choosing a continuation.
            if complete || (batch.len() > size && batch[size - 1].0 != batch[batch.len() - 1].0) {
                break (batch, skipped);
            }
            limit = limit.checked_mul(2).ok_or(Error::Unavailable)?;
        };
        let next_cursor = if rows.len() > size {
            let boundary = rows[size - 1].0;
            let consumed = if rows[size].0 == boundary {
                let count = rows[..size]
                    .iter()
                    .rev()
                    .take_while(|(stamp, _)| *stamp == boundary)
                    .count();
                if boundary == end - 1 {
                    count + skipped
                } else {
                    count
                }
            } else {
                0
            };
            Some(Position::Loki {
                timestamp_ns: boundary.to_string(),
                consumed,
            })
        } else {
            None
        };
        rows.truncate(size);
        Ok(Page {
            records: rows.into_iter().map(|(_, r)| r).collect(),
            truncated: next_cursor.is_some(),
            next_cursor,
            since: query.since,
            until: query.until,
            backend: "loki".into(),
        })
    }

    async fn read_range(
        &self,
        selector: &str,
        start: i64,
        end: i64,
        limit: usize,
    ) -> Result<Option<Vec<(i64, Record)>>> {
        let response = self
            .client()?
            .get(format!("{}/loki/api/v1/query_range", self.url))
            .query(&[
                ("query", selector.to_owned()),
                ("start", start.to_string()),
                ("end", end.to_string()),
                ("direction", "backward".into()),
                ("limit", limit.to_string()),
            ])
            .send()
            .await
            .map_err(|_| Error::Unavailable)?;
        if response.status().as_u16() != 200 {
            return Err(Error::Unavailable);
        }
        let Some(bytes) = read_bounded(response, 8 * 1024 * 1024).await? else {
            return Ok(None);
        };
        let parsed: LokiResponse =
            serde_json::from_slice(&bytes).map_err(|_| Error::Unavailable)?;
        if parsed.status != "success" || parsed.data.result_type != "streams" {
            return Err(Error::Unavailable);
        }
        let mut records = Vec::new();
        for stream in parsed.data.result {
            for (stamp, line) in stream.values {
                let stamp = stamp.parse::<i64>().map_err(|_| Error::Unavailable)?;
                if !(start..end).contains(&stamp) {
                    return Err(Error::Unavailable);
                }
                let value: Value = serde_json::from_str(&line).map_err(|_| Error::Unavailable)?;
                let record: Record =
                    serde_json::from_value(value.get("record").cloned().ok_or(Error::Unavailable)?)
                        .map_err(|_| Error::Unavailable)?;
                record.validate().map_err(|_| Error::Unavailable)?;
                records.push((stamp, record));
            }
        }
        records.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
        Ok(Some(records))
    }
}
#[derive(Deserialize)]
struct LokiResponse {
    status: String,
    data: LokiData,
}
#[derive(Deserialize)]
struct LokiData {
    #[serde(rename = "resultType")]
    result_type: String,
    result: Vec<LokiStream>,
}
#[derive(Deserialize)]
struct LokiStream {
    values: Vec<(String, String)>,
}
pub(super) async fn bounded_response(response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    read_bounded(response, limit)
        .await?
        .ok_or(Error::Unavailable)
}

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Ok(None);
        }
        bytes.extend(chunk);
    }
    Ok(Some(bytes))
}
