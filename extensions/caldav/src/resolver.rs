use crate::{Error, Result, codec, graph, schema::*};
use inkcre_core::{Core, knowledge::format_label};
use inkcre_extension_sdk::{Content, ResolverOperation, ResolverRequest, TextContext};
use serde_json::{Value, json};

fn calendar_lexical_text(document: &codec::Component) -> String {
    const FIELDS: &[&str] = &[
        "UID",
        "SUMMARY",
        "DESCRIPTION",
        "LOCATION",
        "COMMENT",
        "CATEGORIES",
        "CONTACT",
        "URL",
        "RESOURCES",
        "ORGANIZER",
        "ATTENDEE",
        "DTSTART",
        "DUE",
        "DTEND",
        "DURATION",
        "STATUS",
        "COMPLETED",
        "PRIORITY",
        "PERCENT-COMPLETE",
        "RRULE",
        "RDATE",
        "EXDATE",
        "EXRULE",
        "RECURRENCE-ID",
    ];
    let mut parts = Vec::new();
    for component in document.children.iter().filter(|c| codec::is_calendar(c)) {
        for property in &component.properties {
            if !FIELDS.contains(&property.name.as_str()) {
                continue;
            }
            for param in ["TZID", "CN"] {
                if let Some(values) = property.params.get(param) {
                    parts.extend(values.iter().cloned());
                }
            }
            parts.push(property.text());
        }
    }
    parts.retain(|value| !value.is_empty());
    parts.join("\n")
}

pub async fn read(core: &Core, request: ResolverRequest) -> Result<Value> {
    let content = match &request.input.content {
        Content::Text(v) => v.as_str(),
        Content::Bytes(_) => return Err(Error::Integrity("DAV roots require inline text")),
    };
    if [COLLECTION, LEGACY_COLLECTION].contains(&request.resolver.as_str()) {
        let root: CollectionContent = serde_json::from_str(content)?;
        let text = root
            .props
            .get("D:displayname")
            .unwrap_or(&root.path)
            .clone();
        return match request.operation {
            ResolverOperation::Solve { .. } => Ok(serde_json::to_value(root)?),
            ResolverOperation::Text { .. } => Ok(json!(text)),
            ResolverOperation::Label { .. } => Ok(json!(format_label("DAV", Some(&text), false))),
            _ => Err(Error::Invalid("DAV Resolver has no custom read methods")),
        };
    }
    if ![CALENDAR, CONTACT, LEGACY_CALENDAR, LEGACY_CONTACT].contains(&request.resolver.as_str()) {
        return Err(Error::Invalid("unknown DAV Resolver"));
    }
    let legacy = [LEGACY_CALENDAR, LEGACY_CONTACT].contains(&request.resolver.as_str());
    let lexical_calendar = [CALENDAR, LEGACY_CALENDAR].contains(&request.resolver.as_str())
        && matches!(
            request.operation,
            ResolverOperation::Text {
                context: TextContext::Lexical,
                ..
            }
        );
    if lexical_calendar || matches!(request.operation, ResolverOperation::Label { .. }) {
        let text = if legacy {
            serde_json::from_str::<ResourceContent>(content)?.text
        } else {
            serde_json::from_str::<ResourceView>(content)?.remainder
        };
        let document = codec::parse(&text)?;
        if lexical_calendar {
            return Ok(json!(calendar_lexical_text(&document)));
        }
        let (kind, text) = if [CONTACT, LEGACY_CONTACT].contains(&request.resolver.as_str()) {
            ("contact".to_owned(), document.value("FN"))
        } else {
            let component = document
                .children
                .iter()
                .find(|c| codec::is_calendar(c))
                .ok_or(Error::Integrity(
                    "calendar resource has no supported component",
                ))?;
            (component.name.clone(), component.value("SUMMARY"))
        };
        return Ok(json!(format_label(&kind, Some(&text), false)));
    }
    let solved = if legacy {
        serde_json::from_str::<ResourceContent>(content)?
    } else {
        graph::solve_resource(core, request.input.block.id).await?
    };
    match request.operation {
        ResolverOperation::Solve { .. } => Ok(serde_json::to_value(solved)?),
        ResolverOperation::Text { .. } => Ok(json!(solved.text)),
        _ => Err(Error::Invalid("DAV Resolver has no custom read methods")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkcre_extension_sdk::{BlockSnapshot, ResolverInput};

    #[tokio::test]
    async fn calendar_index_uses_local_values_without_graph_access() {
        let wire = [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//ProtocolOnly//EN",
            "BEGIN:VTODO",
            "UID:task@example.org",
            "SUMMARY:InKC",
            " re\\, review",
            "DESCRIPTION:notes\\nroom\\;B",
            "DTSTART;TZID=Asia/Hong_Kong:20261214T100000",
            "DUE:20261214T120000Z",
            "STATUS:COMPLETED",
            "RRULE:FREQ=WEEKLY;BYDAY=MO,FR",
            "EXDATE:20261221T020000Z,20261225T020000Z",
            "ATTENDEE;CN=\"Lin: Lan\":mailto:lin@example.org",
            "RELATED-TO:unrelated",
            "ATTACH;VALUE=BINARY;ENCODING=BASE64:YWJj",
            "BEGIN:VALARM",
            "DESCRIPTION:alarm-only",
            "END:VALARM",
            "END:VTODO",
            "BEGIN:VTODO",
            "UID:task@example.org",
            "RECURRENCE-ID:20261228T020000Z",
            "SUMMARY:exception",
            "END:VTODO",
            "END:VCALENDAR",
            "",
        ]
        .join("\r\n");
        let core =
            Core::from_pool(sqlx::PgPool::connect_lazy("postgres://localhost/test").unwrap());
        core.close().await;
        for (resolver, field) in [(LEGACY_CALENDAR, "text"), (CALENDAR, "remainder")] {
            let selection = crate::capability(resolver).relations;
            assert!(!selection.include_in && !selection.include_out);
            let mut root = json!({"href": "fixture.ics", (field): wire});
            if resolver == CALENDAR {
                assert!(serde_json::from_value::<ResourceView>(root.clone()).is_ok());
                root["nextcloud"] = json!({
                    "collection_url": "https://sync.invalid/cal/", "collection_path": "cal",
                    "href": "fixture.ics", "job_id": 12345
                });
                assert!(serde_json::from_value::<GraphContent>(root.clone()).is_err());
            }
            let content = root.to_string();
            let request = |context| ResolverRequest {
                resolver: resolver.into(),
                input: ResolverInput {
                    block: BlockSnapshot {
                        id: 1,
                        resolver: resolver.into(),
                        storage: None,
                        content: content.clone(),
                    },
                    content: Content::Text(content.clone()),
                    relations: vec![],
                },
                operation: ResolverOperation::Text {
                    refresh: false,
                    materialize_missing: false,
                    context,
                },
            };
            assert_eq!(
                read(&core, request(TextContext::Lexical)).await.unwrap(),
                json!(concat!(
                    "task@example.org\nInKCre, review\nnotes\nroom;B\nAsia/Hong_Kong\n",
                    "20261214T100000\n20261214T120000Z\nCOMPLETED\nFREQ=WEEKLY;BYDAY=MO,FR\n",
                    "20261221T020000Z,20261225T020000Z\nLin: Lan\nmailto:lin@example.org\n",
                    "task@example.org\n20261228T020000Z\nexception"
                ))
            );
            if resolver == LEGACY_CALENDAR {
                assert_eq!(
                    read(&core, request(TextContext::Default)).await.unwrap(),
                    json!(wire)
                );
            }
        }
    }
}
