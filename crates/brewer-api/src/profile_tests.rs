use std::{
    cmp::Ordering as CmpOrdering,
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, atomic::Ordering},
};

use anyhow::{Context, Result, ensure};
use brewer_core::{ConnectionMode, connection_plan};
use brewer_process::{LocalPortUnavailable, MeasureOptions, ProfileTest, StartConfig};
use serde::Serialize;
use tokio::{
    sync::{Semaphore, watch},
    task::JoinSet,
};

use crate::{BrewerApi, ProfileTests, lock_error, profiles};

const BATCH_CONCURRENCY: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileTestBatch {
    pub running: bool,
    pub cancelled: bool,
    pub total: usize,
    pub completed: usize,
    pub current_profile_id: Option<String>,
    #[serde(default)]
    pub active_profile_ids: Vec<String>,
}

enum Completion {
    Single,
    Batch,
}

impl BrewerApi {
    pub async fn test_profile(&self, profile_id: &str) -> Result<ProfileTest> {
        let mut cancel = self.cancel_test.subscribe();
        let _test = self
            .profile_test
            .try_lock()
            .context("Уже выполняется проверка профилей")?;
        ensure!(
            !self.closing.load(Ordering::Acquire),
            "BREWER-E завершает работу"
        );

        let result = tokio::select! {
            biased;
            _ = cancel.changed() => Err(anyhow::anyhow!("Проверка профиля отменена")),
            result = self.measure_profile(profile_id, MeasureOptions::default()) => result,
        };
        self.complete_profile_test(profile_id, &result, Completion::Single)?;
        result
    }

    pub async fn test_all_profiles(self: &Arc<Self>) -> Result<()> {
        let cancel = self.cancel_test.subscribe();
        let test = Arc::clone(&self.profile_test)
            .try_lock_owned()
            .context("Уже выполняется проверка профилей")?;
        ensure!(
            !self.closing.load(Ordering::Acquire),
            "BREWER-E завершает работу"
        );
        let profile_ids: Vec<String> = self
            .saved
            .lock()
            .map_err(|_| lock_error())?
            .profiles
            .iter()
            .map(|profile| profile.id.clone())
            .collect();
        let first_profile_id = profile_ids
            .first()
            .context("Добавьте профили для проверки")?;

        {
            let mut tests = self.profile_tests.lock().map_err(|_| lock_error())?;
            tests.errors.clear();
            tests.batch = Some(ProfileTestBatch {
                running: true,
                cancelled: false,
                total: profile_ids.len(),
                completed: 0,
                current_profile_id: Some(first_profile_id.clone()),
                active_profile_ids: Vec::new(),
            });
            tests.revision = tests.revision.wrapping_add(1);
        }
        self.changes.send_replace(());

        let api = Arc::clone(self);
        tokio::spawn(async move {
            let _test = test;
            api.run_profile_test_batch(&profile_ids, cancel).await;
        });

        Ok(())
    }

    pub fn cancel_profile_tests(&self) {
        self.cancel_test.send_replace(());
    }

    /// Sorts profiles in place: fastest tested download speed first (then lowest ping),
    /// untested profiles next, and failed profiles last.
    pub fn sort_profiles_by_speed(&self) -> Result<()> {
        let (results, errors) = {
            let tests = self.profile_tests.lock().map_err(|_| lock_error())?;
            (tests.results.clone(), tests.errors.clone())
        };
        self.mutate(|state| {
            state.profiles.sort_by(|a, b| {
                let ra = results.get(&a.id);
                let rb = results.get(&b.id);
                let ea = errors.contains_key(&a.id);
                let eb = errors.contains_key(&b.id);
                match (ra, rb) {
                    (Some(ta), Some(tb)) => tb
                        .download_mbps
                        .partial_cmp(&ta.download_mbps)
                        .unwrap_or(CmpOrdering::Equal)
                        .then_with(|| ta.ping_ms.cmp(&tb.ping_ms)),
                    (Some(_), None) => CmpOrdering::Less,
                    (None, Some(_)) => CmpOrdering::Greater,
                    (None, None) => ea.cmp(&eb),
                }
            });
            Ok(())
        })?;
        self.changes.send_replace(());
        Ok(())
    }

    /// Selects the fastest tested profile and switches to it (hot-switching if connected).
    pub async fn select_fastest_profile(&self) -> Result<Option<String>> {
        let best_id = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            let tests = self.profile_tests.lock().map_err(|_| lock_error())?;
            state
                .profiles
                .iter()
                .filter_map(|p| {
                    let t = tests.results.get(&p.id)?;
                    Some((p.id.clone(), t.download_mbps, t.ping_ms))
                })
                .max_by(|a, b| {
                    a.1.partial_cmp(&b.1)
                        .unwrap_or(CmpOrdering::Equal)
                        .then_with(|| b.2.cmp(&a.2))
                })
                .map(|(id, _, _)| id)
        };
        if let Some(id) = best_id.clone() {
            let _ = self.hot_switch_profile(Some(id)).await?;
        }
        Ok(best_id)
    }

    pub(crate) fn profile_test_state(&self) -> (u64, Option<ProfileTestBatch>) {
        let tests = self
            .profile_tests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (tests.revision, tests.batch.clone())
    }

    async fn run_profile_test_batch(
        self: &Arc<Self>,
        profile_ids: &[String],
        mut cancel: watch::Receiver<()>,
    ) {
        let semaphore = Arc::new(Semaphore::new(BATCH_CONCURRENCY));
        let mut join_set = JoinSet::new();

        for profile_id in profile_ids {
            let api = Arc::clone(self);
            let sem = Arc::clone(&semaphore);
            let pid = profile_id.clone();
            let mut task_cancel = cancel.clone();
            join_set.spawn(async move {
                let Ok(_permit) = sem.acquire().await else {
                    return;
                };
                if task_cancel.has_changed().unwrap_or(false) {
                    return;
                }
                api.mark_batch_active(&pid, true);
                let result = tokio::select! {
                    biased;
                    _ = task_cancel.changed() => return,
                    result = api.measure_profile(&pid, MeasureOptions::fast_batch()) => result,
                };
                api.mark_batch_active(&pid, false);
                let _ = api.complete_profile_test(&pid, &result, Completion::Batch);
            });
        }

        loop {
            tokio::select! {
                biased;
                _ = cancel.changed() => {
                    join_set.abort_all();
                    while join_set.join_next().await.is_some() {}
                    self.finish_profile_test_batch(true);
                    return;
                }
                joined = join_set.join_next() => {
                    if joined.is_none() {
                        break;
                    }
                }
            }
        }
        self.finish_profile_test_batch(false);
    }

    fn mark_batch_active(&self, profile_id: &str, active: bool) {
        if let Ok(mut tests) = self.profile_tests.lock()
            && let Some(batch) = &mut tests.batch
        {
            if active {
                if !batch.active_profile_ids.iter().any(|id| id == profile_id) {
                    batch.active_profile_ids.push(profile_id.to_owned());
                }
            } else {
                batch.active_profile_ids.retain(|id| id != profile_id);
            }
            batch.current_profile_id = batch.active_profile_ids.first().cloned();
        }
        self.changes.send_replace(());
    }

    fn finish_profile_test_batch(&self, cancelled: bool) {
        let mut tests = self
            .profile_tests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(batch) = &mut tests.batch {
            batch.running = false;
            batch.cancelled = cancelled;
            batch.current_profile_id = None;
            batch.active_profile_ids.clear();
        }
        self.changes.send_replace(());
    }

    fn complete_profile_test(
        &self,
        profile_id: &str,
        result: &Result<ProfileTest>,
        completion: Completion,
    ) -> Result<()> {
        let state = self.saved.lock().map_err(|_| lock_error())?;
        let mut tests = self.profile_tests.lock().map_err(|_| lock_error())?;
        let exists = profiles::find_profile(&state, profile_id).is_ok();
        tests.complete(profile_id, result, completion, exists);
        drop(tests);
        drop(state);
        self.changes.send_replace(());
        Ok(())
    }

    async fn measure_profile(
        &self,
        profile_id: &str,
        options: MeasureOptions,
    ) -> Result<ProfileTest> {
        let (profile, xray_enabled) = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            (
                profiles::find_profile(&state, profile_id)?.clone(),
                state.settings.xray_enabled,
            )
        };
        let mut retries = 2;
        loop {
            let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .context("Не удалось выделить локальный порт для проверки")?;
            let port = socket.local_addr()?.port();
            let plan = connection_plan(
                std::slice::from_ref(&profile),
                ConnectionMode::Proxy,
                port,
                xray_enabled,
            )?;
            drop(socket);

            let res = self
                .processes
                .test_profile_with_options(
                    StartConfig {
                        sing_box: plan.sing_box,
                        xray: plan.xray,
                        ready_ports: plan.ready_ports,
                        clash_api: None,
                        system_proxy_port: None,
                        kill_switch: false,
                        meta: None,
                    },
                    port,
                    options,
                )
                .await;
            match res {
                Ok(measured) => return Ok(measured),
                Err(error)
                    if retries > 0
                        && error
                            .downcast_ref::<LocalPortUnavailable>()
                            .is_some_and(|u| u.port == port) =>
                {
                    retries -= 1;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl ProfileTests {
    fn complete(
        &mut self,
        profile_id: &str,
        result: &Result<ProfileTest>,
        completion: Completion,
        exists: bool,
    ) {
        if exists {
            match result {
                Ok(measurement) => {
                    self.results
                        .insert(profile_id.to_owned(), measurement.clone());
                    self.errors.remove(profile_id);
                }
                Err(error) => {
                    self.results.remove(profile_id);
                    self.errors
                        .insert(profile_id.to_owned(), format!("{error:#}"));
                }
            }
            self.revision = self.revision.wrapping_add(1);
        }

        if matches!(completion, Completion::Batch)
            && let Some(batch) = self.batch.as_mut()
        {
            batch.completed += 1;
            batch.active_profile_ids.retain(|id| id != profile_id);
            batch.current_profile_id = batch.active_profile_ids.first().cloned();
            if batch.completed >= batch.total {
                batch.running = false;
                batch.current_profile_id = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_continues_after_failure_and_single_errors_are_recorded() {
        let mut tests = ProfileTests {
            batch: Some(ProfileTestBatch {
                running: true,
                cancelled: false,
                total: 2,
                completed: 0,
                current_profile_id: Some("first".to_owned()),
                active_profile_ids: vec!["first".to_owned(), "second".to_owned()],
            }),
            ..ProfileTests::default()
        };
        let measurement = ProfileTest {
            ping_ms: 18,
            download_mbps: 42.0,
            bytes_downloaded: 8_388_608,
        };
        tests
            .results
            .insert("first".to_owned(), measurement.clone());

        tests.complete(
            "first",
            &Err(anyhow::anyhow!("Тестовый тайм-аут")),
            Completion::Batch,
            true,
        );

        assert!(!tests.results.contains_key("first"));
        assert_eq!(tests.errors["first"], "Тестовый тайм-аут");
        assert!(tests.batch.as_ref().unwrap().running);
        assert_eq!(tests.batch.as_ref().unwrap().completed, 1);

        tests.complete("second", &Ok(measurement), Completion::Batch, true);

        assert_eq!(tests.results["second"].ping_ms, 18);
        assert_eq!(tests.revision, 2);
        let batch = tests.batch.as_ref().unwrap();
        assert!(!batch.running);
        assert_eq!(batch.completed, 2);
        assert_eq!(batch.current_profile_id, None);

        // Single profile error must also be recorded & clear stale result.
        tests.complete(
            "second",
            &Err(anyhow::anyhow!("Ошибка одиночного теста")),
            Completion::Single,
            true,
        );
        assert!(!tests.results.contains_key("second"));
        assert_eq!(tests.errors["second"], "Ошибка одиночного теста");
    }
}
