//! The grades singletons as their wire messages, which `CourseService` and
//! `InstructorService` share.

use tonic::Status;

use super::{int32, names};
use crate::{data::queries::grades as data, proto::madgrades::v2 as wire};

/// A distribution of grades as its wire message.
pub(super) fn distribution(
    distribution: &data::Distribution,
) -> Result<wire::GradeDistribution, Status> {
    let count = |what, value| int32(what, value);
    Ok(wire::GradeDistribution {
        a_count: count("a_count", distribution.a)?,
        ab_count: count("ab_count", distribution.ab)?,
        b_count: count("b_count", distribution.b)?,
        bc_count: count("bc_count", distribution.bc)?,
        c_count: count("c_count", distribution.c)?,
        d_count: count("d_count", distribution.d)?,
        f_count: count("f_count", distribution.f)?,
        s_count: count("s_count", distribution.s)?,
        u_count: count("u_count", distribution.u)?,
        cr_count: count("cr_count", distribution.cr)?,
        n_count: count("n_count", distribution.n)?,
        p_count: count("p_count", distribution.p)?,
        i_count: count("i_count", distribution.i)?,
        nw_count: count("nw_count", distribution.nw)?,
        nr_count: count("nr_count", distribution.nr)?,
        other_count: count("other_count", distribution.other)?,
        graded: count("graded", distribution.graded())?,
        gpa: distribution.gpa(),
    })
}

fn sections(sections: &[data::SectionGrades]) -> Result<Vec<wire::SectionGrades>, Status> {
    sections
        .iter()
        .map(|section| {
            Ok(wire::SectionGrades {
                section: section.section.clone(),
                instructors: section
                    .instructors
                    .iter()
                    .map(|id| names::instructor(id))
                    .collect(),
                distribution: section
                    .distribution
                    .as_ref()
                    .map(distribution)
                    .transpose()?,
            })
        })
        .collect()
}

fn instructors(
    instructors: &[data::InstructorGrades],
) -> Result<Vec<wire::InstructorGradeTotal>, Status> {
    instructors
        .iter()
        .map(|instructor| {
            Ok(wire::InstructorGradeTotal {
                instructor: names::instructor(&instructor.instructor_id),
                distribution: Some(distribution(&instructor.distribution)?),
            })
        })
        .collect()
}

fn offerings(
    offerings: &[data::OfferingGrades],
) -> Result<Vec<wire::CourseOfferingGradeTotal>, Status> {
    offerings
        .iter()
        .map(|offering| {
            Ok(wire::CourseOfferingGradeTotal {
                course_offering: names::course_offering(
                    &offering.course_id,
                    &offering.course_offering_id,
                ),
                term: names::term(offering.term_code),
                distribution: Some(distribution(&offering.distribution)?),
                sections: sections(&offering.sections)?,
            })
        })
        .collect()
}

/// A course's grades, named for its current ID, as their wire message.
pub(super) fn course(
    course: &str,
    grades: &data::CourseGrades,
) -> Result<wire::CourseGrades, Status> {
    Ok(wire::CourseGrades {
        name: names::grades(&names::course(course)),
        distribution: Some(distribution(&grades.distribution)?),
        course_offerings: offerings(&grades.course_offerings)?,
        instructors: instructors(&grades.instructors)?,
    })
}

/// A course offering's grades, named for its current IDs, as their wire
/// message.
pub(super) fn course_offering(
    course: &str,
    offering: &str,
    grades: &data::CourseOfferingGrades,
) -> Result<wire::CourseOfferingGrades, Status> {
    Ok(wire::CourseOfferingGrades {
        name: names::grades(&names::course_offering(course, offering)),
        distribution: Some(distribution(&grades.distribution)?),
        sections: sections(&grades.sections)?,
        instructors: instructors(&grades.instructors)?,
    })
}

/// An instructor's grades as their wire message.
pub(super) fn instructor(
    instructor: &str,
    grades: &data::InstructorGradesTotal,
) -> Result<wire::InstructorGrades, Status> {
    Ok(wire::InstructorGrades {
        name: names::grades(&names::instructor(instructor)),
        distribution: Some(distribution(&grades.distribution)?),
        course_offerings: offerings(&grades.course_offerings)?,
    })
}

/// A term's campus-wide grades as their wire message.
pub(super) fn term(code: i64, grades: &data::Distribution) -> Result<wire::TermGrades, Status> {
    Ok(wire::TermGrades {
        name: names::grades(&names::term(code)),
        distribution: Some(distribution(grades)?),
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use super::*;

    #[gtest]
    fn converts_a_distribution() {
        let grades = data::Distribution {
            a: 3,
            b: 1,
            s: 2,
            grade_reports: 1,
            ..data::Distribution::default()
        };
        let wire = distribution(&grades).unwrap();
        expect_that!(wire.a_count, eq(3));
        expect_that!(wire.s_count, eq(2));
        expect_that!(wire.graded, eq(4));
        expect_that!(wire.gpa, some(eq(3.75)));
        expect_that!(
            distribution(&data::Distribution::default()).unwrap().gpa,
            none()
        );
    }

    #[gtest]
    fn rejects_a_count_too_large_for_the_wire() {
        let grades = data::Distribution {
            a: i64::from(i32::MAX) + 1,
            ..data::Distribution::default()
        };
        expect_that!(
            distribution(&grades).unwrap_err().code(),
            eq(Code::Internal)
        );
    }
}
