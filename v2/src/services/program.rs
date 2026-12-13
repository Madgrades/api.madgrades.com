//! `ProgramService`: the undergraduate programs and their requirements.

use tonic::{Request, Response, Status};

use super::{
    catalog, int32,
    names::{self, ProgramName},
    respond,
};
use crate::{
    AppState,
    data::queries::{
        ListRequest, catalog as data_catalog,
        programs::{self, CipMatch, Group, Kind, Rule},
    },
    proto::madgrades::v2::{
        CourseRange, GetProgramRequest, ListProgramsRequest, ListProgramsResponse, Program,
        RequirementAlternative, RequirementGroup, RequirementItem,
        program::{CipMatch as WireCipMatch, Kind as WireKind},
        program_service_server,
        requirement_group::{AllCourses, Rule as WireRule},
    },
};

/// `ProgramService`, which reads the current course data.
pub(super) struct ProgramService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl program_service_server::ProgramService for ProgramService {
    async fn get_program(
        &self,
        request: Request<GetProgramRequest>,
    ) -> Result<Response<Program>, Status> {
        let request = request.into_inner();
        let name = ProgramName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.ProgramService/GetProgram",
            &request,
            async |db| {
                let (program, groups) = programs::get(db, &name.program).await?;
                let listings = groups
                    .iter()
                    .flat_map(|g| &g.items)
                    .flat_map(|i| &i.alternatives)
                    .flat_map(|a| &a.listings)
                    .map(String::as_str);
                let courses = data_catalog::courses(db, listings).await?;
                let mut wire = self::program(program)?;
                wire.requirement_groups = groups
                    .into_iter()
                    .map(|g| group(g, &courses))
                    .collect::<Result<_, _>>()?;
                Ok(wire)
            },
        )
        .await
    }

    async fn list_programs(
        &self,
        request: Request<ListProgramsRequest>,
    ) -> Result<Response<ListProgramsResponse>, Status> {
        let request = request.into_inner();
        let list = ListRequest::parse(
            "",
            request.page_size,
            &request.page_token,
            0,
            "",
            &request.filter,
        )?;
        respond(
            &self.state,
            "madgrades.v2.ProgramService/ListPrograms",
            &request,
            async |db| {
                let page = programs::list(db, &list).await?;
                Ok(ListProgramsResponse {
                    programs: page
                        .items
                        .into_iter()
                        .map(program)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }
}

/// A program, without its requirements, as its wire message.
pub(super) fn program(program: programs::Program) -> Result<Program, Status> {
    let kind = match program.kind {
        Kind::Major => WireKind::Major,
        Kind::Option => WireKind::Option,
        Kind::Certificate => WireKind::Certificate,
        Kind::Minor => WireKind::Minor,
    };
    let cip_match = match program.cip_match {
        CipMatch::Linked => WireCipMatch::Linked,
        CipMatch::Inherited => WireCipMatch::Inherited,
        CipMatch::Unlinked => WireCipMatch::Unlinked,
        CipMatch::NotApplicable => WireCipMatch::NotApplicable,
    };
    Ok(Program {
        name: names::program(&program.key),
        display_name: program.display_name,
        kind: kind.into(),
        degree: program.degree.unwrap_or_default(),
        qualifier: program.qualifier.unwrap_or_default(),
        parent: program.parent.as_deref().map_or_default(names::program),
        option_title: program.option_title.unwrap_or_default(),
        found: program.found,
        cip_code: program.cip_code.unwrap_or_default(),
        cip_match: cip_match.into(),
        cip_reason: program.cip_reason.unwrap_or_default(),
        source: Some(catalog::source(program.source)?),
        requirement_groups: Vec::new(),
    })
}

/// A requirement group as its wire message, with the courses its listings
/// name from `courses`.
pub(super) fn group(
    group: Group,
    courses: &std::collections::HashMap<String, data_catalog::ListedCourse>,
) -> Result<RequirementGroup, Status> {
    let optional = |what: &str, n: Option<i64>| n.map(|n| int32(what, n)).transpose();
    Ok(RequirementGroup {
        number: int32("number", group.number)?,
        section: group.section,
        label: group.label.unwrap_or_default(),
        rule: group
            .rule
            .map(|rule| {
                Ok::<_, Status>(match rule {
                    Rule::All => WireRule::AllCourses(AllCourses {}),
                    Rule::Courses(n) => WireRule::CourseCount(int32("course_count", n)?),
                    Rule::Credits(n) => WireRule::CreditCount(int32("credit_count", n)?),
                })
            })
            .transpose()?,
        credits_min: optional("credits_min", group.credits_min)?,
        credits_max: optional("credits_max", group.credits_max)?,
        items: group
            .items
            .into_iter()
            .map(|item| {
                Ok(RequirementItem {
                    number: int32("number", item.number)?,
                    alternatives: item
                        .alternatives
                        .into_iter()
                        .map(|a| {
                            Ok(RequirementAlternative {
                                courses: a
                                    .listings
                                    .into_iter()
                                    .map(|l| {
                                        let course = courses.get(&l).cloned();
                                        catalog::course_reference(l, course.as_ref())
                                    })
                                    .collect(),
                                title: a.title.unwrap_or_default(),
                                credits_min: optional("credits_min", a.credits_min)?,
                                credits_max: optional("credits_max", a.credits_max)?,
                                source: Some(catalog::source(a.source)?),
                            })
                        })
                        .collect::<Result<_, Status>>()?,
                })
            })
            .collect::<Result<_, Status>>()?,
        ranges: group
            .ranges
            .into_iter()
            .map(|r| {
                Ok(CourseRange {
                    subject: r.subject,
                    first_number: int32("first_number", r.first_number)?,
                    last_number: optional("last_number", r.last_number)?,
                })
            })
            .collect::<Result<_, Status>>()?,
        source: Some(catalog::source(group.source)?),
    })
}

#[cfg(test)]
mod tests;
