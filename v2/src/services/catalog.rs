//! The wire messages of what the Guide's catalogs print, which
//! `CourseService` and `ProgramService` share.

use prost_types::{ListValue, Struct, Value, value::Kind};

use super::{int32, names};
use crate::{
    data::queries::catalog::{CatalogSource as DataSource, ListedCourse},
    proto::madgrades::v2::{CatalogSource, CourseReference},
};

/// A source as its wire message, with 0 for an unknown page or column.
pub(super) fn source(source: DataSource) -> Result<CatalogSource, tonic::Status> {
    Ok(CatalogSource {
        edition: source.edition,
        academic_year: source.academic_year,
        url: source.url,
        archive_url: source.archive_url,
        page: int32("page", source.page.unwrap_or_default())?,
        column: int32("column", source.column.unwrap_or_default())?,
    })
}

/// A listing and the ID of the course it names, if any, as its wire message.
pub(super) fn course_reference(listing: String, course: Option<&ListedCourse>) -> CourseReference {
    CourseReference {
        listing,
        course: course.map_or_default(|course| names::course(&course.id)),
        code: course.map_or_default(|course| course.code.clone()),
    }
}

/// A JSON object as a `google.protobuf.Struct`, or `None` if it isn't an
/// object.
pub(super) fn json_struct(value: serde_json::Value) -> Option<Struct> {
    match json_value(value).kind {
        Some(Kind::StructValue(object)) => Some(object),
        _ => None,
    }
}

fn json_value(value: serde_json::Value) -> Value {
    let kind = match value {
        serde_json::Value::Null => Kind::NullValue(0),
        serde_json::Value::Bool(b) => Kind::BoolValue(b),
        serde_json::Value::Number(n) => Kind::NumberValue(n.as_f64().unwrap_or_default()),
        serde_json::Value::String(s) => Kind::StringValue(s),
        serde_json::Value::Array(values) => Kind::ListValue(ListValue {
            values: values.into_iter().map(json_value).collect(),
        }),
        serde_json::Value::Object(fields) => Kind::StructValue(Struct {
            fields: fields
                .into_iter()
                .map(|(k, v)| (k, json_value(v)))
                .collect(),
        }),
    };
    Value { kind: Some(kind) }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    #[gtest]
    fn converts_a_json_tree_to_a_struct() {
        let tree = json_struct(serde_json::json!({
            "type": "course", "code": "MATH 221", "only": false, "count": 3, "args": [],
        }))
        .unwrap();
        expect_that!(
            tree.fields.get("code").and_then(|v| v.kind.clone()),
            some(eq(&Kind::StringValue("MATH 221".to_owned())))
        );
        expect_that!(
            tree.fields.get("count").and_then(|v| v.kind.clone()),
            some(eq(&Kind::NumberValue(3.0)))
        );
        expect_that!(json_struct(serde_json::json!([1])), none());
    }
}
