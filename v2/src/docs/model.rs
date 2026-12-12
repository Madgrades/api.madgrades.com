//! The API's reference, read from the descriptor set: its services and
//! resources, their methods and fields, and their comments rendered from
//! Markdown to HTML.

use std::{
    collections::{HashSet, VecDeque},
    fmt,
};

use prost_reflect::{
    DescriptorError, DescriptorPool, DynamicMessage, EnumDescriptor, ExtensionDescriptor,
    FieldDescriptor, FileDescriptor, Kind, MessageDescriptor, MethodDescriptor, ServiceDescriptor,
    Value,
};
use pulldown_cmark::{Event, Parser, html};

/// The package prefix of the API's own protos.
const PACKAGE: &str = "madgrades.";

/// The URL the examples call the API at.
const BASE_URL: &str = "https://api.madgrades.com";

/// The API's reference.
#[derive(Debug)]
pub(crate) struct Api {
    pub(super) services: Vec<Service>,
    pub(super) resources: Vec<Resource>,
}

/// A service and its methods.
#[derive(Debug)]
pub(crate) struct Service {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) methods: Vec<MethodLink>,
}

/// A method in a service's list, linking to its resource's page.
#[derive(Debug)]
pub(crate) struct MethodLink {
    pub(super) name: String,
    /// The method's full gRPC name, such as
    /// `madgrades.v2.CourseService/GetCourse`.
    pub(super) grpc: String,
    pub(super) resource: Option<String>,
}

/// A resource, its methods, and the messages and enums they use.
#[derive(Debug)]
pub(crate) struct Resource {
    /// The resource's singular name, such as `courseOffering`, which its page
    /// is named by.
    pub(super) slug: String,
    pub(super) name: String,
    /// The resource's type, such as `api.madgrades.com/CourseOffering`.
    pub(super) qualified_type: String,
    pub(super) patterns: Vec<String>,
    pub(super) description: String,
    pub(super) methods: Vec<Method>,
    pub(super) messages: Vec<Message>,
    pub(super) enums: Vec<Enum>,
}

/// A method, with its request's fields, its response and an example call.
#[derive(Debug)]
pub(crate) struct Method {
    pub(super) name: String,
    /// The method's full gRPC name, such as
    /// `madgrades.v2.CourseService/GetCourse`.
    pub(super) grpc: String,
    /// A `curl` command that calls the method with Connect and JSON.
    pub(super) example: String,
    pub(super) description: String,
    pub(super) request: Vec<Field>,
    pub(super) response: TypeName,
}

/// A message and its fields.
#[derive(Debug)]
pub(crate) struct Message {
    pub(super) anchor: String,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) fields: Vec<Field>,
}

/// A field of a message, by its name in the `.proto` file, as the examples
/// in the comments write it in text format.
#[derive(Debug)]
pub(crate) struct Field {
    pub(super) name: String,
    pub(super) type_name: TypeName,
    pub(super) behaviors: Vec<String>,
    pub(super) description: String,
}

/// An enum and its values.
#[derive(Debug)]
pub(crate) struct Enum {
    pub(super) anchor: String,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) values: Vec<EnumValue>,
}

/// A value of an enum.
#[derive(Debug)]
pub(crate) struct EnumValue {
    pub(super) name: String,
    pub(super) description: String,
}

/// A field's type, linking to where it's described.
#[derive(Debug)]
pub(crate) struct TypeName {
    pub(super) label: String,
    pub(super) href: Option<String>,
}

/// An annotation the docs need that the descriptor set doesn't define.
#[derive(Debug)]
pub(crate) enum ModelError {
    /// The descriptor set isn't valid.
    Descriptor(DescriptorError),
    /// The descriptor set doesn't define an extension, such as
    /// `google.api.field_behavior`.
    MissingExtension(&'static str),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Descriptor(error) => write!(f, "the descriptor set isn't valid: {error}"),
            Self::MissingExtension(name) => {
                write!(f, "the descriptor set doesn't define {name}")
            }
        }
    }
}

impl std::error::Error for ModelError {}

impl Api {
    /// Reads the reference from an encoded descriptor set, which must include
    /// the files the API's protos import.
    pub(crate) fn decode(descriptor_set: &[u8]) -> Result<Self, ModelError> {
        let pool = DescriptorPool::decode(descriptor_set).map_err(ModelError::Descriptor)?;
        let reader = Reader::new(&pool)?;
        Ok(reader.api())
    }

    /// Every method's full gRPC name, such as
    /// `madgrades.v2.CourseService/GetCourse`.
    #[cfg(test)]
    pub(crate) fn methods(&self) -> impl Iterator<Item = &str> {
        self.services
            .iter()
            .flat_map(|service| &service.methods)
            .map(|method| method.grpc.as_str())
    }

    /// The resource with the singular name `slug`.
    pub(crate) fn resource(&self, slug: &str) -> Option<&Resource> {
        self.resources.iter().find(|resource| resource.slug == slug)
    }
}

/// The `google.api` extensions the docs read.
struct Extensions {
    field_behavior: ExtensionDescriptor,
    resource: ExtensionDescriptor,
    resource_reference: ExtensionDescriptor,
}

/// A resource message's annotation.
struct ResourceInfo {
    message: MessageDescriptor,
    resource_type: String,
    patterns: Vec<String>,
    slug: String,
}

/// Reads the reference from a descriptor pool.
struct Reader<'a> {
    pool: &'a DescriptorPool,
    extensions: Extensions,
    resources: Vec<ResourceInfo>,
}

impl<'a> Reader<'a> {
    fn new(pool: &'a DescriptorPool) -> Result<Self, ModelError> {
        let extension = |name: &'static str| {
            pool.get_extension_by_name(name)
                .ok_or(ModelError::MissingExtension(name))
        };
        let extensions = Extensions {
            field_behavior: extension("google.api.field_behavior")?,
            resource: extension("google.api.resource")?,
            resource_reference: extension("google.api.resource_reference")?,
        };
        // Sorting by pattern puts each resource next to its parent.
        let mut resources: Vec<_> = pool
            .all_messages()
            .filter(|message| message.package_name().starts_with(PACKAGE))
            .filter_map(|message| {
                let resource = message_extension(&message.options(), &extensions.resource)?;
                Some(ResourceInfo {
                    resource_type: string_field(&resource, "type"),
                    patterns: string_list_field(&resource, "pattern"),
                    slug: string_field(&resource, "singular"),
                    message,
                })
            })
            .collect();
        resources.sort_by(|a, b| a.patterns.cmp(&b.patterns));
        Ok(Self {
            pool,
            extensions,
            resources,
        })
    }

    fn api(&self) -> Api {
        let services = self
            .services()
            .map(|service| self.service(&service))
            .collect();
        let resources = self
            .resources
            .iter()
            .map(|resource| self.resource(resource))
            .collect();
        Api {
            services,
            resources,
        }
    }

    fn services(&self) -> impl Iterator<Item = ServiceDescriptor> + '_ {
        self.pool
            .services()
            .filter(|service| service.package_name().starts_with(PACKAGE))
    }

    fn service(&self, service: &ServiceDescriptor) -> Service {
        Service {
            name: service.name().to_owned(),
            description: describe(&service.parent_file(), service.path()),
            methods: service
                .methods()
                .map(|method| MethodLink {
                    name: method.name().to_owned(),
                    grpc: grpc_name(&method),
                    resource: self
                        .method_resource(&method)
                        .map(|resource| resource.slug.clone()),
                })
                .collect(),
        }
    }

    fn resource(&self, resource: &ResourceInfo) -> Resource {
        let message = &resource.message;
        let methods: Vec<_> = self
            .services()
            .flat_map(|service| service.methods().collect::<Vec<_>>())
            .filter(|method| {
                self.method_resource(method)
                    .is_some_and(|info| info.message == *message)
            })
            .collect();

        // The resource's page describes the resource, its methods' responses,
        // and the messages and enums they use, but links to other resources'
        // pages rather than repeating them.
        let mut queue: VecDeque<_> = std::iter::once(message.clone())
            .chain(methods.iter().map(MethodDescriptor::output))
            .collect();
        let mut seen = HashSet::new();
        let mut messages = Vec::new();
        let mut enums: Vec<EnumDescriptor> = Vec::new();
        while let Some(next) = queue.pop_front() {
            if !seen.insert(next.full_name().to_owned()) {
                continue;
            }
            for field in next.fields() {
                match field.kind() {
                    Kind::Message(child) if self.resource_info(&child).is_none() => {
                        queue.push_back(child);
                    }
                    Kind::Enum(child) if !enums.contains(&child) => enums.push(child),
                    _ => {}
                }
            }
            messages.push(self.message(&next, &resource.slug));
        }

        Resource {
            slug: resource.slug.clone(),
            name: message.name().to_owned(),
            qualified_type: resource.resource_type.clone(),
            patterns: resource.patterns.clone(),
            description: describe(&message.parent_file(), message.path()),
            methods: methods
                .iter()
                .map(|method| self.method(method, &resource.slug))
                .collect(),
            messages,
            enums: enums.iter().map(enumeration).collect(),
        }
    }

    fn method(&self, method: &MethodDescriptor, page: &str) -> Method {
        let grpc = grpc_name(method);
        Method {
            name: method.name().to_owned(),
            example: self.example(method, &grpc),
            grpc,
            description: describe(&method.parent_file(), method.path()),
            request: method
                .input()
                .fields()
                .map(|field| self.field(&field, page))
                .collect(),
            response: self.type_name(&method.output(), page),
        }
    }

    /// A `curl` command that calls `method` with the Connect protocol, its
    /// request as JSON with its required fields. Resource names are written as their patterns, such as
    /// `courses/{course}`, and other strings as their field's name.
    fn example(&self, method: &MethodDescriptor, grpc: &str) -> String {
        let fields: Vec<_> = method
            .input()
            .fields()
            .filter(|field| self.behaviors(field).iter().any(|b| b == "REQUIRED"))
            .map(|field| {
                let value = self
                    .reference_pattern(&field)
                    .unwrap_or_else(|| format!("{{{}}}", field.name()));
                let value = format!("{value:?}");
                let value = if field.is_list() {
                    format!("[{value}]")
                } else {
                    value
                };
                format!("{:?}: {value}", field.name())
            })
            .collect();

        let mut lines = vec!["curl".to_owned()];
        if crate::accounts::needs_token(&format!("/{grpc}")) {
            lines.push("-H \"Authorization: Bearer $MADGRADES_API_TOKEN\"".to_owned());
        }
        lines.push("-H \"Content-Type: application/json\"".to_owned());
        lines.push(format!("-d '{{{}}}'", fields.join(", ")));
        lines.push(format!("{BASE_URL}/{grpc}"));
        lines.join(" \\\n  ")
    }

    /// The pattern of the resource a field refers to, if it refers to one.
    fn reference_pattern(&self, field: &FieldDescriptor) -> Option<String> {
        let reference = message_extension(&field.options(), &self.extensions.resource_reference)?;
        let resource_type = string_field(&reference, "type");
        self.resources
            .iter()
            .find(|resource| resource.resource_type == resource_type)?
            .patterns
            .first()
            .cloned()
    }

    fn message(&self, message: &MessageDescriptor, page: &str) -> Message {
        Message {
            anchor: message.full_name().to_owned(),
            name: short_name(message.full_name()).to_owned(),
            description: describe(&message.parent_file(), message.path()),
            fields: message
                .fields()
                .map(|field| self.field(&field, page))
                .collect(),
        }
    }

    fn field(&self, field: &FieldDescriptor, page: &str) -> Field {
        let mut type_name = match field.kind() {
            Kind::Message(message) => self.type_name(&message, page),
            Kind::Enum(enumeration) => TypeName {
                label: short_name(enumeration.full_name()).to_owned(),
                href: Some(format!("#{}", enumeration.full_name())),
            },
            scalar => TypeName {
                label: scalar_name(&scalar).to_owned(),
                href: None,
            },
        };
        let options = field.options();
        if let Some(reference) = message_extension(&options, &self.extensions.resource_reference) {
            let resource_type = string_field(&reference, "type");
            if let Some(resource) = self
                .resources
                .iter()
                .find(|resource| resource.resource_type == resource_type)
            {
                type_name = TypeName {
                    label: format!("{} name", resource.message.name()),
                    href: Some(format!("/docs/{}", resource.slug)),
                };
            }
        }
        if field.is_list() {
            type_name.label = format!("repeated {}", type_name.label);
        } else if field.field_descriptor_proto().proto3_optional() {
            type_name.label = format!("optional {}", type_name.label);
        }

        Field {
            name: field.name().to_owned(),
            type_name,
            behaviors: self.behaviors(field),
            description: describe(&field.parent_file(), field.path()),
        }
    }

    /// The names of a field's behaviors, such as `REQUIRED`.
    fn behaviors(&self, field: &FieldDescriptor) -> Vec<String> {
        match field
            .options()
            .get_extension(&self.extensions.field_behavior)
            .as_ref()
        {
            Value::List(values) => values
                .iter()
                .filter_map(Value::as_enum_number)
                .filter_map(|number| behavior_name(&self.extensions.field_behavior, number))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Names a message type, linking to its resource's page or, on `page`, to
    /// where the page describes it.
    fn type_name(&self, message: &MessageDescriptor, page: &str) -> TypeName {
        let href = match self.resource_info(message) {
            Some(resource) if resource.slug != page => format!("/docs/{}", resource.slug),
            _ => format!("#{}", message.full_name()),
        };
        TypeName {
            label: short_name(message.full_name()).to_owned(),
            href: Some(href),
        }
    }

    fn resource_info(&self, message: &MessageDescriptor) -> Option<&ResourceInfo> {
        self.resources
            .iter()
            .find(|resource| resource.message == *message)
    }

    /// The resource a method is about: the resource it returns, the
    /// resource its request's `name` refers to, as a custom method's does,
    /// or the resource its response lists. A page method's `name` decides
    /// over the courses its page lists. A page method without a `name` is
    /// about the resource the messages its response lists refer to, such as
    /// the search page's courses, or else the first its request refers to.
    /// Last, it's the resource its response holds, as a lookup's does.
    fn method_resource(&self, method: &MethodDescriptor) -> Option<&ResourceInfo> {
        let output = method.output();
        self.resource_info(&output)
            .or_else(|| {
                let name = method.input().get_field_by_name("name")?;
                self.referenced(&name)
            })
            .or_else(|| {
                output.fields().find_map(|field| match field.kind() {
                    Kind::Message(message) if field.is_list() => self.resource_info(&message),
                    _ => None,
                })
            })
            .or_else(|| {
                output.fields().find_map(|field| match field.kind() {
                    Kind::Message(message) if field.is_list() => {
                        message.fields().find_map(|f| self.referenced(&f))
                    }
                    _ => None,
                })
            })
            .or_else(|| method.input().fields().find_map(|f| self.referenced(&f)))
            .or_else(|| {
                output.fields().find_map(|field| match field.kind() {
                    Kind::Message(message) => self.resource_info(&message),
                    _ => None,
                })
            })
    }

    /// The resource `field` refers to, by its resource reference.
    fn referenced(&self, field: &FieldDescriptor) -> Option<&ResourceInfo> {
        let reference = message_extension(&field.options(), &self.extensions.resource_reference)?;
        let resource_type = string_field(&reference, "type");
        self.resources
            .iter()
            .find(|resource| resource.resource_type == resource_type)
    }
}

/// A method's full gRPC name, such as
/// `madgrades.v2.CourseService/GetCourse`, which is its path without the
/// leading `/`.
fn grpc_name(method: &MethodDescriptor) -> String {
    format!("{}/{}", method.parent_service().full_name(), method.name())
}

fn enumeration(enumeration: &EnumDescriptor) -> Enum {
    Enum {
        anchor: enumeration.full_name().to_owned(),
        name: short_name(enumeration.full_name()).to_owned(),
        description: describe(&enumeration.parent_file(), enumeration.path()),
        values: enumeration
            .values()
            .map(|value| EnumValue {
                name: value.name().to_owned(),
                description: describe(&value.parent_file(), value.path()),
            })
            .collect(),
    }
}

fn behavior_name(extension: &ExtensionDescriptor, number: i32) -> Option<String> {
    match extension.kind() {
        Kind::Enum(behavior) => behavior
            .get_value(number)
            .map(|value| value.name().to_owned()),
        _ => None,
    }
}

/// A type's name within the API's package, such as `CourseOffering.Section`,
/// or its full name if it's from another package, such as
/// `google.type.TimeOfDay`.
fn short_name(full_name: &str) -> &str {
    full_name.strip_prefix("madgrades.v2.").unwrap_or(full_name)
}

fn scalar_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Double => "double",
        Kind::Float => "float",
        Kind::Int32 => "int32",
        Kind::Int64 => "int64",
        Kind::Uint32 => "uint32",
        Kind::Uint64 => "uint64",
        Kind::Sint32 => "sint32",
        Kind::Sint64 => "sint64",
        Kind::Fixed32 => "fixed32",
        Kind::Fixed64 => "fixed64",
        Kind::Sfixed32 => "sfixed32",
        Kind::Sfixed64 => "sfixed64",
        Kind::Bool => "bool",
        Kind::String => "string",
        Kind::Bytes => "bytes",
        Kind::Message(_) => "message",
        Kind::Enum(_) => "enum",
    }
}

fn message_extension(
    options: &DynamicMessage,
    extension: &ExtensionDescriptor,
) -> Option<DynamicMessage> {
    if !options.has_extension(extension) {
        return None;
    }
    match options.get_extension(extension).as_ref() {
        Value::Message(message) => Some(message.clone()),
        _ => None,
    }
}

fn string_field(message: &DynamicMessage, name: &str) -> String {
    message
        .get_field_by_name(name)
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn string_list_field(message: &DynamicMessage, name: &str) -> Vec<String> {
    message
        .get_field_by_name(name)
        .and_then(|value| {
            value.as_list().map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The leading comment of the element at `path` in `file`, from its source
/// info, rendered as HTML.
fn describe(file: &FileDescriptor, path: &[i32]) -> String {
    let comment = file
        .file_descriptor_proto()
        .source_code_info
        .as_ref()
        .and_then(|info| info.location.iter().find(|location| location.path == path))
        .and_then(|location| location.leading_comments.as_deref())
        .unwrap_or_default();
    markdown(comment)
}

/// Renders a comment's Markdown as HTML. Text between `(--` and `--)` is for
/// the API's maintainers, as [AIP-192](https://aip.dev/192) describes, so
/// it's left out, and HTML in a comment is shown as text.
pub(crate) fn markdown(comment: &str) -> String {
    let mut text = String::new();
    let mut rest = comment;
    while let Some(start) = rest.find("(--") {
        text.push_str(&rest[..start]);
        rest = rest[start..]
            .find("--)")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    text.push_str(rest);

    // Comments keep the space after `//`, which would indent every line.
    let text: String = text
        .lines()
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");

    let events = Parser::new(&text).map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        event => event,
    });
    let mut output = String::new();
    html::push_html(&mut output, events);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::DESCRIPTOR_SET;

    fn api() -> Api {
        Api::decode(DESCRIPTOR_SET).unwrap()
    }

    #[test]
    fn reads_services_and_resources() {
        let api = api();
        let services: Vec<_> = api.services.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            services,
            [
                "CourseService",
                "TermService",
                "CoursePageService",
                "CoursePrerequisitesPageService",
                "ExplorePageService",
                "InstructorService",
                "InstructorPageService",
                "ProgramService",
                "ProgramPageService",
                "SubjectService",
                "SearchPageService",
                "SubjectPageService",
                "VersionService"
            ]
        );
        let resources: Vec<_> = api.resources.iter().map(|r| r.slug.as_str()).collect();
        assert_eq!(
            resources,
            [
                "course",
                "courseGrades",
                "courseOffering",
                "courseOfferingGrades",
                "courseRequisites",
                "instructor",
                "instructorGrades",
                "program",
                "subject",
                "term",
                "termGrades",
                "version"
            ]
        );
    }

    #[test]
    fn reads_methods() {
        let api = api();
        let course = api.resource("course").unwrap();
        let methods: Vec<_> = course.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            methods,
            [
                "GetCourse",
                "ListCourses",
                "ResolveCourseListing",
                "SearchCourses",
                "ShowCoursePage",
                "ShowCoursePrerequisitesPage",
                "ShowSearchPage"
            ]
        );

        let get = &course.methods[0];
        assert_eq!(get.grpc, "madgrades.v2.CourseService/GetCourse");
        assert_eq!(get.request[0].name, "name");
        assert_eq!(get.request[0].behaviors, ["REQUIRED"]);
        assert_eq!(get.response.label, "Course");
        assert_eq!(get.response.href.as_deref(), Some("#madgrades.v2.Course"));
        assert!(
            get.description
                .contains("<pre><code class=\"language-textproto\">name: \"courses/641b1ff9")
        );

        let list = &course.methods[1];
        assert_eq!(list.request[0].name, "page_size");
        assert_eq!(list.request[0].behaviors, ["OPTIONAL"]);
    }

    #[test]
    fn writes_examples() {
        let api = api();
        let example = |slug: &str, method: &str| {
            let resource = api.resource(slug).unwrap();
            let method = resource.methods.iter().find(|m| m.name == method).unwrap();
            method.example.clone()
        };
        assert_eq!(
            example("course", "GetCourse"),
            "curl \\
  -H \"Authorization: Bearer $MADGRADES_API_TOKEN\" \\
  -H \"Content-Type: application/json\" \\
  -d '{\"name\": \"courses/{course}\"}' \\
  https://api.madgrades.com/madgrades.v2.CourseService/GetCourse"
        );
        assert_eq!(
            example("courseOffering", "ListCourseOfferings"),
            "curl \\
  -H \"Authorization: Bearer $MADGRADES_API_TOKEN\" \\
  -H \"Content-Type: application/json\" \\
  -d '{\"parent\": \"courses/{course}\"}' \\
  https://api.madgrades.com/madgrades.v2.CourseService/ListCourseOfferings"
        );
        assert!(
            example("courseGrades", "GetCourseGrades")
                .contains(r#"-d '{"name": "courses/{course}/grades"}'"#)
        );
        assert!(example("course", "SearchCourses").contains(r#"-d '{"query": "{query}"}'"#));
        assert!(
            example("instructor", "BatchGetInstructors")
                .contains(r#"-d '{"names": ["instructors/{instructor}"]}'"#)
        );
        assert!(example("course", "ListCourses").contains("-d '{}'"));
        // VersionService needs no token.
        assert_eq!(
            example("version", "GetVersion"),
            "curl \\
  -H \"Content-Type: application/json\" \\
  -d '{\"name\": \"version\"}' \\
  https://api.madgrades.com/madgrades.v2.VersionService/GetVersion"
        );
    }

    #[test]
    fn reads_fields() {
        let api = api();
        let offering = api.resource("courseOffering").unwrap();
        assert_eq!(offering.patterns, ["courses/{course}/offerings/{offering}"]);
        let message = &offering.messages[0];
        assert_eq!(message.name, "CourseOffering");
        let name = &message.fields[0];
        assert_eq!(name.behaviors, ["IDENTIFIER"]);
        let term = &message.fields[1];
        assert_eq!(term.type_name.label, "Term name");
        assert_eq!(term.type_name.href.as_deref(), Some("/docs/term"));
        let sections = &message.fields[5];
        assert_eq!(sections.type_name.label, "repeated CourseOffering.Section");
        assert_eq!(sections.behaviors, ["OUTPUT_ONLY"]);

        let names: Vec<_> = offering.messages.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"google.type.TimeOfDay"), "{names:?}");
        assert!(names.contains(&"ListCourseOfferingsResponse"), "{names:?}");
        let enums: Vec<_> = offering.enums.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(enums, ["google.type.DayOfWeek"]);
    }

    #[test]
    fn links_other_resources() {
        let api = api();
        let grades = api.resource("courseGrades").unwrap();
        let message = &grades.messages[0];
        let offerings = message
            .fields
            .iter()
            .find(|f| f.name == "course_offerings")
            .unwrap();
        assert_eq!(
            offerings.type_name.href.as_deref(),
            Some("#madgrades.v2.CourseOfferingGradeTotal")
        );
        let list = api.resource("course").unwrap();
        let response = list.methods[1].response.href.as_deref();
        assert_eq!(response, Some("#madgrades.v2.ListCoursesResponse"));
    }

    #[test]
    fn reads_optional_fields_and_enums() {
        let api = api();
        let term = api.resource("term").unwrap();
        let season = term.messages[0]
            .fields
            .iter()
            .find(|f| f.name == "season")
            .unwrap();
        assert_eq!(season.type_name.label, "Term.Season");
        assert_eq!(
            season.type_name.href.as_deref(),
            Some("#madgrades.v2.Term.Season")
        );
        assert_eq!(term.enums[0].values[1].name, "SEASON_FALL");
        assert!(term.enums[0].values[1].description.contains("fall"));

        let subject = api.resource("subject").unwrap();
        let gpa = subject.messages[0]
            .fields
            .iter()
            .find(|f| f.name == "gpa")
            .unwrap();
        assert_eq!(gpa.type_name.label, "optional double");
    }

    #[test]
    fn lists_every_method() {
        let api = api();
        let methods: Vec<_> = api.methods().collect();
        assert_eq!(methods.len(), 31);
        assert!(methods.contains(&"madgrades.v2.CourseService/GetCourseOfferingGrades"));
        // A page method without a `name` is about what its request filters by.
        let subject = api.resource("subject").unwrap();
        assert!(
            subject
                .methods
                .iter()
                .any(|m| m.grpc == "madgrades.v2.ExplorePageService/ShowExplorePage")
        );
        let course = api.resource("course").unwrap();
        assert!(
            course
                .methods
                .iter()
                .any(|m| m.grpc == "madgrades.v2.SearchPageService/ShowSearchPage")
        );
        let instructor = api.resource("instructor").unwrap();
        assert!(
            instructor
                .methods
                .iter()
                .any(|m| m.grpc == "madgrades.v2.InstructorPageService/ShowInstructorPage")
        );
        let subject = api.resource("subject").unwrap();
        assert!(
            subject
                .methods
                .iter()
                .any(|m| m.grpc == "madgrades.v2.SubjectPageService/ShowSubjectPage")
        );
        for service in &api.services {
            for method in &service.methods {
                assert!(method.resource.is_some(), "{}", method.name);
            }
        }
    }

    #[test]
    fn rejects_invalid_descriptor_sets() {
        let error = Api::decode(b"not a descriptor set").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the descriptor set isn't valid")
        );
        let error = Api::decode(&[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the descriptor set doesn't define google.api.field_behavior"
        );
    }

    #[test]
    fn renders_markdown() {
        assert_eq!(
            markdown(" Gets a `course`.\n\n ```textproto\n a: 1\n ```\n"),
            "<p>Gets a <code>course</code>.</p>\n<pre><code class=\"language-textproto\">a: 1\n</code></pre>\n"
        );
    }

    #[test]
    fn leaves_out_internal_comments() {
        assert_eq!(
            markdown(" Public.\n\n (-- api-linter: rule=disabled\n     why. --)\n"),
            "<p>Public.</p>\n"
        );
        assert_eq!(markdown(" Public. (-- unclosed"), "<p>Public.</p>\n");
    }

    #[test]
    fn escapes_html() {
        assert_eq!(
            markdown("<script>x</script>"),
            "&lt;script&gt;x&lt;/script&gt;"
        );
    }
}
