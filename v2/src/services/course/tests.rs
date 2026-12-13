//! `CourseService`'s methods over gRPC, against the course-db fixture.

use googletest::prelude::*;
use tonic::{Code, Status};

use crate::{
    proto::{
        google::r#type::DayOfWeek,
        madgrades::v2::{
            CourseReference, GetCourseGradesRequest, GetCourseOfferingGradesRequest,
            GetCourseOfferingRequest, GetCourseRequest, GetCourseRequisitesRequest,
            ListCourseOfferingsRequest, ListCoursesRequest, ResolveCourseListingRequest,
            SearchCoursesRequest, course_requisites::ParseCoverage,
            course_service_client::CourseServiceClient,
        },
    },
    services::testing::Server,
};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const CS_252_1252: &str = "42d22794-76d2-37eb-9092-840b067069dd";
const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";
const MATH_221_LEGACY: &str = "ba5e501e-ce8d-30f5-afc5-974a94abb3b4";
const INTL_BUS_365: &str = "6e9aa1b1-8d83-3978-8f70-d990571a58c0";
const INTL_BUS_365_LEGACY: &str = "2eafe9a6-8a4b-3c84-841b-8df193fbd0f3";
const INTL_BUS_365_1244: &str = "30242efe-5ebb-3146-9ff4-639dc4abb834";
const INTL_BUS_365_1244_LEGACY: &str = "0d65f057-1308-3316-89cc-a2229fc5c139";

type Client = CourseServiceClient<tonic::transport::Channel>;

async fn client(server: &Server) -> Client {
    CourseServiceClient::new(server.channel().await)
}

fn code_and_message(status: &Status) -> (Code, &str) {
    (status.code(), status.message())
}

#[gtest]
#[tokio::test]
async fn gets_a_course() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: &str| {
        server.request(GetCourseRequest {
            name: name.to_owned(),
        })
    };

    let course = client
        .get_course(get(&format!("courses/{CS_252}")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(course.name, eq(&format!("courses/{CS_252}")));
    expect_that!(course.number, eq("252"));
    expect_that!(course.title, eq("Introduction to Computer Engineering"));
    expect_that!(
        course.subjects,
        elements_are![eq("subjects/266"), eq("subjects/320")]
    );
    expect_that!(course.graded, eq(1383));
    expect_that!(course.gpa, some(gt(0.0)));

    // A legacy ID gets the course with its current name.
    let course = client
        .get_course(get(&format!("courses/{MATH_221_LEGACY}")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(course.name, eq(&format!("courses/{MATH_221}")));
    expect_that!(course.legacy_ids, elements_are![eq(MATH_221_LEGACY)]);

    let status = client.get_course(get("courses/nope")).await.unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::NotFound, "courses/nope doesn't exist."))
    );
    let status = client.get_course(get("subjects/266")).await.unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn lists_courses() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut list =
        async |request: ListCoursesRequest| client.list_courses(server.request(request)).await;

    let all = list(ListCoursesRequest::default())
        .await
        .unwrap()
        .into_inner();
    expect_that!(all.courses, len(eq(10)));
    expect_that!(all.total_size, eq(10));
    expect_that!(all.next_page_token, eq(""));

    // Pages of 4 add up to the whole list.
    let mut paged = Vec::new();
    let mut page_token = String::new();
    loop {
        let page = list(ListCoursesRequest {
            page_size: 4,
            page_token,
            ..ListCoursesRequest::default()
        })
        .await
        .unwrap()
        .into_inner();
        expect_that!(page.courses, len(le(4)));
        paged.extend(page.courses);
        if page.next_page_token.is_empty() {
            break;
        }
        page_token = page.next_page_token;
    }
    expect_that!(paged, eq(&all.courses));

    let math = list(ListCoursesRequest {
        filter: r#"subjects:"subjects/600""#.to_owned(),
        order_by: "gpa desc".to_owned(),
        ..ListCoursesRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    let numbers: Vec<_> = math.courses.iter().map(|c| c.number.clone()).collect();
    expect_that!(numbers, elements_are![eq("340"), eq("221"), eq("222")]);
    expect_that!(math.total_size, eq(3));

    let status = list(ListCoursesRequest {
        order_by: "title".to_owned(),
        ..ListCoursesRequest::default()
    })
    .await
    .unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((
            Code::InvalidArgument,
            "order_by can't have \"title\"; it can have name, gpa, graded, number, average_graded."
        ))
    );
    let status = list(ListCoursesRequest {
        filter: "subjects:266".to_owned(),
        ..ListCoursesRequest::default()
    })
    .await
    .unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn skips_courses() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut list =
        async |request: ListCoursesRequest| client.list_courses(server.request(request)).await;
    let all = list(ListCoursesRequest {
        order_by: "graded desc".to_owned(),
        ..ListCoursesRequest::default()
    })
    .await
    .unwrap()
    .into_inner();
    let page = |page_size, page_token: &str, skip| ListCoursesRequest {
        page_size,
        page_token: page_token.to_owned(),
        skip,
        order_by: "graded desc".to_owned(),
        ..ListCoursesRequest::default()
    };

    // Skipping alone starts that many in.
    let skipped = list(page(3, "", 4)).await.unwrap().into_inner();
    expect_that!(skipped.courses, eq(&all.courses[4..7]));
    expect_that!(skipped.total_size, eq(10));

    // With a token, it skips from the token's position, and the next token
    // carries on from the page it returned.
    let after = list(page(2, &skipped.next_page_token, 1))
        .await
        .unwrap()
        .into_inner();
    expect_that!(after.courses, eq(&all.courses[8..10]));
    expect_that!(after.next_page_token, eq(""));
    let first = list(page(2, "", 0)).await.unwrap().into_inner();
    let next = list(page(2, &first.next_page_token, 0))
        .await
        .unwrap()
        .into_inner();
    expect_that!(next.courses, eq(&all.courses[2..4]));

    // Past the end is an empty last page that still counts the matches.
    let past = list(page(3, "", 50)).await.unwrap().into_inner();
    expect_that!(past.courses, is_empty());
    expect_that!(past.next_page_token, eq(""));
    expect_that!(past.total_size, eq(10));

    let status = list(page(3, "", -1)).await.unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::InvalidArgument, "skip can't be negative."))
    );
}

#[gtest]
#[tokio::test]
async fn searches_courses() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut search = async |query: &str, page_size, page_token: &str| {
        let request = SearchCoursesRequest {
            query: query.to_owned(),
            page_size,
            page_token: page_token.to_owned(),
            ..SearchCoursesRequest::default()
        };
        client.search_courses(server.request(request)).await
    };

    // The best match first.
    let found = search("cs 300", 0, "").await.unwrap().into_inner();
    expect_that!(
        found.courses.first().map(|c| c.name.clone()),
        some(eq(&format!("courses/{CS_300}")))
    );

    let all = search("math", 0, "").await.unwrap().into_inner();
    expect_that!(all.courses, len(eq(3)));
    expect_that!(all.total_size, eq(3));
    let first = search("math", 2, "").await.unwrap().into_inner();
    let second = search("math", 2, &first.next_page_token)
        .await
        .unwrap()
        .into_inner();
    expect_that!(second.next_page_token, eq(""));
    let paged: Vec<_> = first.courses.into_iter().chain(second.courses).collect();
    expect_that!(paged, eq(&all.courses));

    let status = search("", 0, "").await.unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::InvalidArgument, "query is required."))
    );
    let status = search("math", 0, "x").await.unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn searches_courses_filtered_and_by_number() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let request = SearchCoursesRequest {
        query: "cs".to_owned(),
        page_size: 1,
        filter: r#"instructors:"instructors/0006188083""#.to_owned(),
        order_by: "number desc".to_owned(),
        ..SearchCoursesRequest::default()
    };
    let found = client
        .search_courses(server.request(request))
        .await
        .unwrap()
        .into_inner();
    let numbers: Vec<_> = found.courses.iter().map(|c| c.number.as_str()).collect();
    assert_eq!(numbers, ["540"]);
    expect_that!(found.total_size, eq(2));
    expect_that!(found.next_page_token, not(eq("")));

    for (filter, order_by, message) in [
        ("title = x", "", "filter can't have \"title\""),
        (
            "",
            "gpa",
            "order_by can't have \"gpa\"; it can have number.",
        ),
    ] {
        let request = SearchCoursesRequest {
            query: "cs".to_owned(),
            filter: filter.to_owned(),
            order_by: order_by.to_owned(),
            ..SearchCoursesRequest::default()
        };
        let status = client
            .search_courses(server.request(request))
            .await
            .unwrap_err();
        expect_that!(status.code(), eq(Code::InvalidArgument));
        expect_that!(status.message(), contains_substring(message));
    }
}

#[gtest]
#[tokio::test]
async fn gets_a_course_offering() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: String| server.request(GetCourseOfferingRequest { name });

    let offering = client
        .get_course_offering(get(format!("courses/{CS_252}/offerings/{CS_252_1252}")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        offering.name,
        eq(&format!("courses/{CS_252}/offerings/{CS_252_1252}"))
    );
    expect_that!(offering.term, eq("terms/1252"));
    expect_that!(offering.number, eq("252"));
    expect_that!(
        offering.subjects,
        elements_are![eq("subjects/266"), eq("subjects/320")]
    );
    let first = &offering.sections[0];
    expect_that!(first.session, eq("A1"));
    expect_that!(first.enrollment, some(eq(131)));
    expect_that!(first.meetings, len(eq(2)));
    let meeting = &first.meetings[0];
    expect_that!(meeting.times, some(anything()));
    expect_that!(meeting.days, not(is_empty()));
    expect_that!(
        meeting
            .days
            .iter()
            .all(|&day| day >= DayOfWeek::Monday as i32),
        eq(true)
    );
    expect_that!(
        first
            .instructors
            .iter()
            .all(|i| i.starts_with("instructors/")),
        eq(true)
    );

    // Legacy IDs get the offering with its current name.
    let offering = client
        .get_course_offering(get(format!(
            "courses/{INTL_BUS_365_LEGACY}/offerings/{INTL_BUS_365_1244_LEGACY}"
        )))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        offering.name,
        eq(&format!(
            "courses/{INTL_BUS_365}/offerings/{INTL_BUS_365_1244}"
        ))
    );
    expect_that!(
        offering.legacy_ids,
        elements_are![eq(INTL_BUS_365_1244_LEGACY)]
    );

    // An offering of another course doesn't exist under this one.
    let name = format!("courses/{INTL_BUS_365}/offerings/{CS_252_1252}");
    let status = client
        .get_course_offering(get(name.clone()))
        .await
        .unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::NotFound, format!("{name} doesn't exist.").as_str()))
    );
    let status = client
        .get_course_offering(get(format!("courses/{CS_252}")))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn lists_course_offerings() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let mut list = async |parent: &str, filter: &str, page_size| {
        let request = ListCourseOfferingsRequest {
            parent: parent.to_owned(),
            filter: filter.to_owned(),
            page_size,
            ..ListCourseOfferingsRequest::default()
        };
        client.list_course_offerings(server.request(request)).await
    };

    let terms = |offerings: &[crate::proto::madgrades::v2::CourseOffering]| {
        offerings.iter().map(|o| o.term.clone()).collect::<Vec<_>>()
    };
    // A legacy parent lists the course's offerings, newest first.
    let offerings = list(&format!("courses/{INTL_BUS_365_LEGACY}"), "", 0)
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        terms(&offerings.course_offerings),
        elements_are![eq("terms/1252"), eq("terms/1244"), eq("terms/1244")]
    );

    let every = list(
        "courses/-",
        r#"term = "terms/1252" AND subjects:"subjects/320""#,
        0,
    )
    .await
    .unwrap()
    .into_inner();
    expect_that!(
        every
            .course_offerings
            .iter()
            .map(|o| o.name.clone())
            .collect::<Vec<_>>(),
        elements_are![eq(&format!("courses/{CS_252}/offerings/{CS_252_1252}"))]
    );

    let first = list("courses/-", "", 1).await.unwrap().into_inner();
    expect_that!(first.course_offerings, len(eq(1)));
    expect_that!(first.next_page_token, not(eq("")));
    expect_that!(first.total_size, gt(1));

    let status = list("courses/nope", "", 0).await.unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::NotFound, "courses/nope doesn't exist."))
    );
    let status = list("", "", 0).await.unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::InvalidArgument, "parent is required."))
    );
}

#[gtest]
#[tokio::test]
async fn gets_a_courses_grades() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: String| server.request(GetCourseGradesRequest { name });

    let grades = client
        .get_course_grades(get(format!("courses/{CS_252}/grades")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(grades.name, eq(&format!("courses/{CS_252}/grades")));
    expect_that!(
        grades.distribution.as_ref().map(|d| d.graded),
        some(eq(1383))
    );
    let terms: Vec<_> = grades
        .course_offerings
        .iter()
        .map(|o| o.term.clone())
        .collect();
    expect_that!(terms, elements_are![eq("terms/1252"), eq("terms/1244")]);
    let graded: Vec<_> = grades
        .instructors
        .iter()
        .map(|i| i.distribution.as_ref().map_or(0, |d| d.graded))
        .collect();
    expect_that!(graded, not(is_empty()));
    expect_that!(graded.windows(2).all(|pair| pair[0] >= pair[1]), eq(true));

    // A legacy ID gets the grades under the course's current name.
    let grades = client
        .get_course_grades(get(format!("courses/{MATH_221_LEGACY}/grades")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(grades.name, eq(&format!("courses/{MATH_221}/grades")));

    let status = client
        .get_course_grades(get("courses/nope/grades".to_owned()))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::NotFound));
    let status = client
        .get_course_grades(get(format!("courses/{CS_252}")))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::InvalidArgument));
}

#[gtest]
#[tokio::test]
async fn gets_a_course_offerings_grades() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: String| server.request(GetCourseOfferingGradesRequest { name });

    let grades = client
        .get_course_offering_grades(get(format!(
            "courses/{INTL_BUS_365_LEGACY}/offerings/{INTL_BUS_365_1244_LEGACY}/grades"
        )))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        grades.name,
        eq(&format!(
            "courses/{INTL_BUS_365}/offerings/{INTL_BUS_365_1244}/grades"
        ))
    );

    let grades = client
        .get_course_offering_grades(get(format!(
            "courses/{CS_252}/offerings/{CS_252_1252}/grades"
        )))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        grades.distribution.as_ref().map(|d| d.a_count),
        some(eq(285))
    );
    expect_that!(grades.sections, not(is_empty()));
    expect_that!(
        grades.sections[0].instructors,
        elements_are![eq("instructors/0005886956")]
    );
    expect_that!(grades.instructors, not(is_empty()));

    let status = client
        .get_course_offering_grades(get(format!(
            "courses/{INTL_BUS_365}/offerings/{CS_252_1252}/grades"
        )))
        .await
        .unwrap_err();
    expect_that!(status.code(), eq(Code::NotFound));
}

#[gtest]
#[tokio::test]
async fn gets_a_course_by_its_code() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let course = client
        .get_course(server.request(GetCourseRequest {
            name: "courses/ixjw".to_owned(),
        }))
        .await
        .unwrap()
        .into_inner();
    expect_that!(course.name, eq(&format!("courses/{CS_252}")));
    expect_that!(course.code, eq("ixjw"));
}

#[gtest]
#[tokio::test]
async fn resolves_a_listing_to_its_course() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let resolve = |listing: &str| {
        server.request(ResolveCourseListingRequest {
            listing: listing.to_owned(),
        })
    };

    for listing in ["COMP SCI 252", "e-c-e-252", "compsci252"] {
        let course = client
            .resolve_course_listing(resolve(listing))
            .await
            .unwrap()
            .into_inner()
            .course
            .unwrap();
        expect_that!(course.name, eq(&format!("courses/{CS_252}")), "{listing}");
        expect_that!(course.code, eq("ixjw"));
    }

    let status = client
        .resolve_course_listing(resolve("history 999"))
        .await
        .unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((Code::NotFound, "No course was listed as history 999."))
    );
    let status = client
        .resolve_course_listing(resolve("history"))
        .await
        .unwrap_err();
    expect_that!(
        code_and_message(&status),
        eq((
            Code::InvalidArgument,
            "listing must be a subject's abbreviation and a course number, like `COMP SCI 577`, \
             not \"history\"."
        ))
    );
}

#[gtest]
#[tokio::test]
async fn gets_a_course_s_requisites_by_any_of_its_ids() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: String| server.request(GetCourseRequisitesRequest { name });

    let requisites = client
        .get_course_requisites(get(format!("courses/{MATH_221_LEGACY}/requisites")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        requisites.name,
        eq(&format!("courses/{MATH_221}/requisites"))
    );
    expect_that!(requisites.parse_coverage(), eq(ParseCoverage::Full));
    expect_that!(requisites.text, not(eq("")));
    expect_that!(requisites.tree, some(anything()));
    let source = requisites.source.unwrap();
    expect_that!(source.edition, starts_with("guide-catalog:ay:2026-27:"));
    expect_that!(source.url, eq(&source.archive_url));
    expect_that!(
        source.url,
        starts_with("https://github.com/Madgrades/madgrades-pdf-archive/releases/download/")
    );
    expect_that!(source.page, gt(0));

    let cs_300 = client
        .get_course_requisites(get(format!("courses/{CS_300}/requisites")))
        .await
        .unwrap()
        .into_inner();
    expect_that!(
        cs_300.courses,
        contains(matches_pattern!(CourseReference {
            listing: eq("COMP SCI/E C E 252"),
            course: eq(&format!("courses/{CS_252}")),
            code: eq("ixjw"),
        }))
    );
    expect_that!(cs_300.exclusions, elements_are![eq("COMP SCI 367")]);
}

#[gtest]
#[tokio::test]
async fn rejects_requisites_of_a_missing_course_or_a_bad_name() {
    let server = Server::start().await;
    let mut client = client(&server).await;
    let get = |name: &str| {
        server.request(GetCourseRequisitesRequest {
            name: name.to_owned(),
        })
    };
    let missing = client
        .get_course_requisites(get(
            "courses/00000000-0000-0000-0000-000000000000/requisites",
        ))
        .await
        .unwrap_err();
    expect_that!(missing.code(), eq(Code::NotFound));
    let bad = client
        .get_course_requisites(get(&format!("courses/{CS_300}")))
        .await
        .unwrap_err();
    expect_that!(bad.code(), eq(Code::InvalidArgument));
}
