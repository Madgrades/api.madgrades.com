//! `CourseService`: courses, their offerings, and their grades.

use tonic::{Request, Response, Status};

use super::{
    catalog, grades, int32,
    names::{self, CourseName, CourseOfferingName, CourseParent},
    respond,
};
use crate::{
    AppState,
    data::{
        Database,
        queries::{
            ListRequest,
            courses::{self, ListingKey},
            grades as data_grades,
            offerings::{self, Day, Meeting, Offering, Section, TimeOfDay},
            requisites::{self as data_requisites, Coverage, Requisites},
        },
        search::CourseSearchRequest,
    },
    proto::{
        google::r#type::{DayOfWeek, TimeOfDay as WireTimeOfDay},
        madgrades::v2::{
            Course, CourseGrades, CourseOffering, CourseOfferingGrades, CourseRequisites,
            GetCourseGradesRequest, GetCourseOfferingGradesRequest, GetCourseOfferingRequest,
            GetCourseRequest, GetCourseRequisitesRequest, ListCourseOfferingsRequest,
            ListCourseOfferingsResponse, ListCoursesRequest, ListCoursesResponse,
            ResolveCourseListingRequest, ResolveCourseListingResponse, SearchCoursesRequest,
            SearchCoursesResponse, course_offering, course_requisites::ParseCoverage,
            course_service_server,
        },
    },
};

/// `CourseService`, which reads the current course data.
pub(super) struct CourseService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl course_service_server::CourseService for CourseService {
    async fn get_course(
        &self,
        request: Request<GetCourseRequest>,
    ) -> Result<Response<Course>, Status> {
        let request = request.into_inner();
        let name = CourseName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/GetCourse",
            &request,
            async |db| course(courses::get(db, &name.course).await?),
        )
        .await
    }

    async fn resolve_course_listing(
        &self,
        request: Request<ResolveCourseListingRequest>,
    ) -> Result<Response<ResolveCourseListingResponse>, Status> {
        let request = request.into_inner();
        let listing = ListingKey::parse(&request.listing).ok_or_else(|| {
            Status::invalid_argument(if request.listing.is_empty() {
                "listing is required.".to_owned()
            } else {
                format!(
                    "listing must be a subject's abbreviation and a course number, like \
                     `COMP SCI 577`, not {:?}.",
                    request.listing
                )
            })
        })?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/ResolveCourseListing",
            &request,
            async |db| {
                Ok(ResolveCourseListingResponse {
                    course: Some(course(courses::lookup(db, &listing).await?)?),
                })
            },
        )
        .await
    }

    async fn list_courses(
        &self,
        request: Request<ListCoursesRequest>,
    ) -> Result<Response<ListCoursesResponse>, Status> {
        let request = request.into_inner();
        let list = ListRequest::parse(
            "",
            request.page_size,
            &request.page_token,
            request.skip,
            &request.order_by,
            &request.filter,
        )?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/ListCourses",
            &request,
            async |db| {
                let page = courses::list(db, &list).await?;
                Ok(ListCoursesResponse {
                    courses: page
                        .items
                        .into_iter()
                        .map(course)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn search_courses(
        &self,
        request: Request<SearchCoursesRequest>,
    ) -> Result<Response<SearchCoursesResponse>, Status> {
        let request = request.into_inner();
        let search = CourseSearchRequest::parse(
            &request.query,
            request.page_size,
            &request.page_token,
            request.skip,
            &request.order_by,
            &request.filter,
        )?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/SearchCourses",
            &request,
            async |db| {
                let page = courses::search(db, &search).await?;
                Ok(SearchCoursesResponse {
                    courses: page
                        .items
                        .into_iter()
                        .map(course)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn get_course_grades(
        &self,
        request: Request<GetCourseGradesRequest>,
    ) -> Result<Response<CourseGrades>, Status> {
        let request = request.into_inner();
        let name = CourseName::parse_grades("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/GetCourseGrades",
            &request,
            async |db| {
                // The name has the course's current ID, which may not be the
                // one asked for.
                let current = courses::resolve(db, &name.course).await?;
                let course_grades = data_grades::course(db, &current).await?;
                grades::course(&current, &course_grades)
            },
        )
        .await
    }

    async fn get_course_requisites(
        &self,
        request: Request<GetCourseRequisitesRequest>,
    ) -> Result<Response<CourseRequisites>, Status> {
        let request = request.into_inner();
        let name = CourseName::parse_requisites("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/GetCourseRequisites",
            &request,
            async |db| read_requisites(db, &name.course).await,
        )
        .await
    }

    async fn get_course_offering(
        &self,
        request: Request<GetCourseOfferingRequest>,
    ) -> Result<Response<CourseOffering>, Status> {
        let request = request.into_inner();
        let name = CourseOfferingName::parse("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/GetCourseOffering",
            &request,
            async |db| course_offering(offerings::get(db, &name.course, &name.offering).await?),
        )
        .await
    }

    async fn list_course_offerings(
        &self,
        request: Request<ListCourseOfferingsRequest>,
    ) -> Result<Response<ListCourseOfferingsResponse>, Status> {
        let request = request.into_inner();
        let parent = CourseParent::parse("parent", &request.parent)?;
        let list = ListRequest::parse(
            &request.parent,
            request.page_size,
            &request.page_token,
            request.skip,
            &request.order_by,
            &request.filter,
        )?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/ListCourseOfferings",
            &request,
            async |db| {
                let page = offerings::list(db, parent.course(), &list).await?;
                Ok(ListCourseOfferingsResponse {
                    course_offerings: page
                        .items
                        .into_iter()
                        .map(course_offering)
                        .collect::<Result<_, _>>()?,
                    next_page_token: page.next_page_token.unwrap_or_default(),
                    total_size: int32("total_size", page.total_size.unwrap_or_default())?,
                })
            },
        )
        .await
    }

    async fn get_course_offering_grades(
        &self,
        request: Request<GetCourseOfferingGradesRequest>,
    ) -> Result<Response<CourseOfferingGrades>, Status> {
        let request = request.into_inner();
        let name = CourseOfferingName::parse_grades("name", &request.name)?;
        respond(
            &self.state,
            "madgrades.v2.CourseService/GetCourseOfferingGrades",
            &request,
            async |db| {
                let (course, offering) =
                    offerings::resolve(db, &name.course, &name.offering).await?;
                let offering_grades = data_grades::offering(db, &course, &offering).await?;
                grades::course_offering(&course, &offering, &offering_grades)
            },
        )
        .await
    }
}

/// A course as its wire message.
pub(super) fn course(course: courses::Course) -> Result<Course, Status> {
    Ok(Course {
        name: names::course(&course.id),
        number: course.number,
        subjects: course
            .subjects
            .iter()
            .map(|code| names::subject(code))
            .collect(),
        title: course.title,
        titles: course.titles,
        legacy_ids: course.legacy_ids,
        graded: int32("graded", course.grades.graded)?,
        grade_reports: int32("grade_reports", course.grades.grade_reports)?,
        gpa: course.grades.gpa,
        code: course.code,
    })
}

/// The requisites of the course with `id`, which may be a legacy ID or a
/// code, as their wire message. Their name has the course's current ID,
/// which may not be the one asked for.
///
/// # Errors
///
/// Returns `NOT_FOUND` if there's no such course.
pub(super) async fn read_requisites(db: &Database, id: &str) -> Result<CourseRequisites, Status> {
    let current = courses::resolve(db, id).await?;
    course_requisites(&current, data_requisites::get(db, &current).await?)
}

/// The requisites of the course with ID `course` as their wire message.
pub(super) fn course_requisites(
    course: &str,
    requisites: Requisites,
) -> Result<CourseRequisites, Status> {
    let name = names::requisites(&names::course(course));
    let Requisites::InCatalog(requisites) = requisites else {
        return Ok(CourseRequisites {
            name,
            parse_coverage: ParseCoverage::NotInCatalog.into(),
            ..CourseRequisites::default()
        });
    };
    let requisites = *requisites;
    Ok(CourseRequisites {
        name,
        text: requisites.text,
        parse_coverage: wire_coverage(requisites.coverage).into(),
        tree: requisites.tree.and_then(catalog::json_struct),
        exclusions: requisites.exclusions,
        courses: requisites
            .courses
            .into_iter()
            .map(|(listing, course)| catalog::course_reference(listing, course.as_ref()))
            .collect(),
        source: Some(catalog::source(requisites.source)?),
        requirement_edition: requisites.since_edition.unwrap_or_default(),
    })
}

/// How much of a course's requisites are in their tree, as its wire enum.
pub(super) fn wire_coverage(coverage: Coverage) -> ParseCoverage {
    match coverage {
        Coverage::Full => ParseCoverage::Full,
        Coverage::Partial => ParseCoverage::Partial,
        Coverage::Unparsed => ParseCoverage::Unparsed,
        Coverage::None => ParseCoverage::None,
    }
}

fn course_offering(offering: Offering) -> Result<CourseOffering, Status> {
    Ok(CourseOffering {
        name: names::course_offering(&offering.course_id, &offering.id),
        term: names::term(offering.term_code),
        number: offering.number,
        subjects: offering
            .subjects
            .iter()
            .map(|code| names::subject(code))
            .collect(),
        title: offering.title,
        sections: offering
            .sections
            .into_iter()
            .map(section)
            .collect::<Result<_, _>>()?,
        legacy_ids: offering.legacy_ids,
    })
}

fn section(section: Section) -> Result<course_offering::Section, Status> {
    Ok(course_offering::Section {
        component: section.component,
        number: section.number,
        session: section.session,
        enrollment: section
            .enrollment
            .map(|enrollment| int32("enrollment", enrollment))
            .transpose()?,
        meetings: section.meetings.into_iter().map(meeting).collect(),
        instructors: section
            .instructors
            .iter()
            .map(|id| names::instructor(id))
            .collect(),
    })
}

fn meeting(meeting: Meeting) -> course_offering::Meeting {
    course_offering::Meeting {
        times: meeting.times.map(|times| course_offering::meeting::Times {
            start_time: Some(time_of_day(times.start)),
            end_time: Some(time_of_day(times.end)),
        }),
        days: meeting
            .days
            .into_iter()
            .map(|day| day_of_week(day) as i32)
            .collect(),
        facility: meeting.facility,
    }
}

fn time_of_day(time: TimeOfDay) -> WireTimeOfDay {
    WireTimeOfDay {
        hours: i32::from(time.hours),
        minutes: i32::from(time.minutes),
        seconds: 0,
        nanos: 0,
    }
}

fn day_of_week(day: Day) -> DayOfWeek {
    match day {
        Day::Monday => DayOfWeek::Monday,
        Day::Tuesday => DayOfWeek::Tuesday,
        Day::Wednesday => DayOfWeek::Wednesday,
        Day::Thursday => DayOfWeek::Thursday,
        Day::Friday => DayOfWeek::Friday,
        Day::Saturday => DayOfWeek::Saturday,
        Day::Sunday => DayOfWeek::Sunday,
    }
}

#[cfg(test)]
mod tests;
