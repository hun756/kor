//! Per-node check context shared by every opcode family module.

use kor_diag::DiagCode;

use super::{
    KirNodeId, KirRegionId, KirValId, KirVerifyError, Omega, compare_value_types, error,
    input_types, node_error, result_matches, result_matches_kind, result_types,
};
use crate::types::{KirType, KirTypeId};

pub(super) struct NodeCheckCtx<'a> {
    pub(super) omega: &'a Omega,
    pub(super) region: KirRegionId,
    pub(super) node_id: KirNodeId,
    pub(super) results: &'a [KirValId],
    errors: &'a mut Vec<KirVerifyError>,
}

impl<'a> NodeCheckCtx<'a> {
    pub(super) fn new(
        omega: &'a Omega,
        region: KirRegionId,
        node_id: KirNodeId,
        results: &'a [KirValId],
        errors: &'a mut Vec<KirVerifyError>,
    ) -> Self {
        Self {
            omega,
            region,
            node_id,
            results,
            errors,
        }
    }

    pub(super) fn result_types(&self) -> Vec<KirTypeId> {
        result_types(self.omega, self.results)
    }

    pub(super) fn value_types(&self, values: &[KirValId]) -> Vec<KirTypeId> {
        input_types(self.omega, values)
    }

    pub(super) fn result_matches(&mut self, expected: &[KirTypeId]) -> bool {
        let omega = self.omega;
        let region = self.region;
        let node_id = self.node_id;
        result_matches(omega, self.results, expected, region, node_id, self.errors)
    }

    pub(super) fn result_matches_kind(&mut self, predicate: impl Fn(&KirType) -> bool) -> bool {
        let omega = self.omega;
        let region = self.region;
        let node_id = self.node_id;
        result_matches_kind(omega, self.results, predicate, region, node_id, self.errors)
    }

    pub(super) fn compare_value_types(
        &mut self,
        values: &[KirValId],
        expected: &[KirTypeId],
        in_region: KirRegionId,
    ) {
        let omega = self.omega;
        compare_value_types(omega, values, expected, in_region, None, self.errors);
    }

    pub(super) fn fail(&mut self, message: impl Into<String>) {
        let region = self.region;
        let node_id = self.node_id;
        self.errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            message,
            region,
            node_id,
        ));
    }

    pub(super) fn fail_code(&mut self, code: DiagCode, message: impl Into<String>) {
        let region = self.region;
        let node_id = self.node_id;
        self.errors.push(node_error(code, message, region, node_id));
    }

    pub(super) fn fail_unscoped(&mut self, code: DiagCode, message: impl Into<String>) {
        self.errors.push(error(code, message));
    }
}
