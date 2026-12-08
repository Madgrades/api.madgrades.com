//! `CourseService`: courses, their offerings, and their grades.

use tonic::{Request, Response, Status};

use super::unimplemented;
use crate::proto::madgrades::v2::{
    Course, CourseGrades, CourseOffering, CourseOfferingGrades, GetCourseGradesRequest,
    GetCourseOfferingGradesRequest, GetCourseOfferingRequest, GetCourseRequest,
    ListCourseOfferingsRequest, ListCourseOfferingsResponse, ListCoursesRequest,
    ListCoursesResponse, SearchCoursesRequest, SearchCoursesResponse, course_service_server,
};

/// `CourseService`, whose methods aren't implemented yet.
pub(super) struct CourseService;

#[tonic::async_trait]
impl course_service_server::CourseService for CourseService {
    async fn get_course(&self, _: Request<GetCourseRequest>) -> Result<Response<Course>, Status> {
        unimplemented("GetCourse")
    }

    async fn list_courses(
        &self,
        _: Request<ListCoursesRequest>,
    ) -> Result<Response<ListCoursesResponse>, Status> {
        unimplemented("ListCourses")
    }

    async fn search_courses(
        &self,
        _: Request<SearchCoursesRequest>,
    ) -> Result<Response<SearchCoursesResponse>, Status> {
        unimplemented("SearchCourses")
    }

    async fn get_course_grades(
        &self,
        _: Request<GetCourseGradesRequest>,
    ) -> Result<Response<CourseGrades>, Status> {
        unimplemented("GetCourseGrades")
    }

    async fn get_course_offering(
        &self,
        _: Request<GetCourseOfferingRequest>,
    ) -> Result<Response<CourseOffering>, Status> {
        unimplemented("GetCourseOffering")
    }

    async fn list_course_offerings(
        &self,
        _: Request<ListCourseOfferingsRequest>,
    ) -> Result<Response<ListCourseOfferingsResponse>, Status> {
        unimplemented("ListCourseOfferings")
    }

    async fn get_course_offering_grades(
        &self,
        _: Request<GetCourseOfferingGradesRequest>,
    ) -> Result<Response<CourseOfferingGrades>, Status> {
        unimplemented("GetCourseOfferingGrades")
    }
}
