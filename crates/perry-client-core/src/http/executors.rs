//! The executor ("runner") calls of the REST client (design-v6 section 6.3, WI-091).

use perry_protocol::executor::ExecutorInfo;
use perry_protocol::rest::{
    CreateEnrollmentRequest, Empty, Enrollment, ExecutorList, UpdateExecutorRequest,
};
use perry_protocol::{ExecutorId, WorkspaceId};
use reqwest::Method;

use super::Api;
use crate::error::Result;

impl Api {
    /// All executors of the instance (instance admins).
    pub async fn executors(&self) -> Result<Vec<ExecutorInfo>> {
        Ok(self.get::<ExecutorList>("/executors").await?.items)
    }

    /// The executors that a workspace can use (members).
    pub async fn workspace_executors(&self, workspace: WorkspaceId) -> Result<Vec<ExecutorInfo>> {
        let path = format!("/workspaces/{workspace}/executors");
        Ok(self.get::<ExecutorList>(&path).await?.items)
    }

    /// Make a one-time enrollment token (instance admins).
    pub async fn create_enrollment(&self, name: &str) -> Result<Enrollment> {
        let request = CreateEnrollmentRequest {
            name: name.to_owned(),
        };
        self.post("/executors/enrollments", &request).await
    }

    /// Change the name, the user labels or the workspaces of an executor. The answer body is
    /// not used: the caller loads the list again.
    pub async fn update_executor(
        &self,
        executor: ExecutorId,
        request: &UpdateExecutorRequest,
    ) -> Result<()> {
        let rb = self
            .request(Method::PATCH, &format!("/executors/{executor}"))
            .json(request);
        let _: serde_json::Value = self.send(rb).await?;
        Ok(())
    }

    /// Revoke an executor. The server closes its connection.
    pub async fn revoke_executor(&self, executor: ExecutorId) -> Result<()> {
        let rb = self.request(Method::DELETE, &format!("/executors/{executor}"));
        let _: Empty = self.send(rb).await?;
        Ok(())
    }

    /// Delete a revoked executor for ever (`POST /executors/{id}/delete`, answer 204). The
    /// server answers 409 when the executor is not revoked.
    pub async fn delete_executor(&self, executor: ExecutorId) -> Result<()> {
        let rb = self
            .request(Method::POST, &format!("/executors/{executor}/delete"))
            .json(&Empty {});
        self.send_raw(rb).await?;
        Ok(())
    }
}
