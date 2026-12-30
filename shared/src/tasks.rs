/*
 *  SRP - Secure Reverse Proxy
 *  Copyright (C) 2026  SRP Team
 *
 *  This program is free software: you can redistribute it and/or modify
 *  it under the terms of the GNU Affero General Public License as
 *  published by the Free Software Foundation, either version 3 of the
 *  License, or (at your option) any later version.
 *
 *  This program is distributed in the hope that it will be useful,
 *  but WITHOUT ANY WARRANTY; without even the implied warranty of
 *  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 *  GNU Affero General Public License for more details.
 *
 *  You should have received a copy of the GNU Affero General Public License
 *  along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

//! Child tasks in a [`JoinSet`]. They report their errors themselves, so
//! only a panic is left to be logged here.

use log::error;
use tokio::task::{JoinError, JoinSet};

/// Log it if a child task has panicked.
pub fn log_panic(result: Result<(), JoinError>) {
    if let Err(e) = result {
        error!("task failed: {e}");
    }
}

/// Wait until all child tasks have ended.
pub async fn drain(mut tasks: JoinSet<()>) {
    while let Some(result) = tasks.join_next().await {
        log_panic(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    };

    #[tokio::test]
    async fn drain_waits_for_all_tasks_even_if_one_panics() {
        let finished = Arc::new(AtomicU32::new(0));
        let mut tasks = JoinSet::new();
        tasks.spawn(async { panic!("expected in this test") });
        for _ in 0..3 {
            let finished = Arc::clone(&finished);
            tasks.spawn(async move {
                tokio::task::yield_now().await;
                finished.fetch_add(1, Relaxed);
            });
        }
        drain(tasks).await;
        assert_eq!(finished.load(Relaxed), 3);
    }
}
