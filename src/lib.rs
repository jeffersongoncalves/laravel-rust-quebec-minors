//! Quebec Law 25 minors for Laravel for Rust: keep the age from age checks that expire (never the
//! document or birth date), require the consent of the person having parental authority or the
//! tutor under 14 (ss. 4.1 and 14) through a verified guardian link, treat users with no age result
//! as minors when the service is likely used by them, keep profiling technology off for anyone but
//! reliably verified adults (s. 8.1), and guard routes with [`EnsureVerifiedAdult`].

use std::marker::PhantomData;

use laravel::auth::Authenticatable;
use laravel::config::{Config, Env};
use laravel::console::clap;
use laravel::container::Registrar;
use laravel::db::{self, col};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoResponse, Middleware, Next, Redirect, Request, Response};
use laravel::model::{create, model, update};
use laravel::time::{Span, Timestamp, ToSpan, tz::TimeZone};
use laravel_rust_privacy::Subject;
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssuranceMethod {
    /// Never a reliable age check.
    SelfDeclaration,
    /// Age signal from the operating system.
    OsSignal,
    /// Age signal from the app store.
    StoreSignal,
    Document,
    FacialEstimation,
    VerifiableCredential,
    /// Age stated by a linked, verified guardian.
    Guardian,
}

impl AssuranceMethod {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelfDeclaration => "self_declaration",
            Self::OsSignal => "os_signal",
            Self::StoreSignal => "store_signal",
            Self::Document => "document",
            Self::FacialEstimation => "facial_estimation",
            Self::VerifiableCredential => "verifiable_credential",
            Self::Guardian => "guardian",
        }
    }
}

/// Package config. Change it with `config.section_mut::<MinorsConfig>()` in the app.
#[derive(Debug, Clone)]
pub struct MinorsConfig {
    /// `QUEBEC_MINORS_CONSENT_AGE`, default 14: under it, the person having parental authority or
    /// the tutor consents (ss. 4.1 and 14).
    pub consent_age: u32,
    /// Methods that count as reliable age checks. Never self-declaration.
    pub reliable_methods: Vec<AssuranceMethod>,
    /// How long a result stays valid, per method (`None` = forever).
    pub valid_for: Vec<(AssuranceMethod, Option<Span>)>,
    /// `QUEBEC_MINORS_LIKELY_ACCESS`, default true: the service is likely used by minors, so
    /// users with no age result are treated as minors where it matters.
    pub likely_access: bool,
    /// `QUEBEC_MINORS_VERIFY_URL`: where [`EnsureVerifiedAdult`] sends users; unset = 403.
    pub verify_url: Option<String>,
}

impl Default for MinorsConfig {
    fn default() -> Self {
        use AssuranceMethod as M;
        Self {
            consent_age: 14,
            reliable_methods: vec![
                M::OsSignal,
                M::StoreSignal,
                M::Document,
                M::FacialEstimation,
                M::VerifiableCredential,
            ],
            valid_for: vec![
                (M::SelfDeclaration, Some(1.year())),
                (M::OsSignal, Some(30.days())),
                (M::StoreSignal, Some(30.days())),
                (M::Document, Some(1.year())),
                (M::FacialEstimation, Some(1.year())),
                (M::VerifiableCredential, Some(1.year())),
                (M::Guardian, Some(1.year())),
            ],
            likely_access: true,
            verify_url: None,
        }
    }
}

fn config() -> MinorsConfig {
    laravel::config::config().section::<MinorsConfig>().clone()
}

/// One age check: the age at `assured_at`, never what was used to reach it.
#[model(table = "quebec_age_assurances")]
pub struct AgeAssurance {
    pub id: i64,
    pub subject_type: String,
    pub subject_id: String,
    pub age: i64,
    pub method: String,
    pub provider: Option<String>,
    pub assured_at: Timestamp,
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl AgeAssurance {
    /// The checked age plus the whole years since the check (a lower bound).
    #[must_use]
    pub fn current_age(&self) -> i64 {
        let (then, now) = (
            self.assured_at.to_zoned_datetime(TimeZone::UTC).date(),
            Timestamp::now().to_zoned_datetime(TimeZone::UTC).date(),
        );
        let mut years = i64::from(now.year() - then.year());
        if (now.month(), now.day()) < (then.month(), then.day()) {
            years -= 1;
        }
        self.age + years.max(0)
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.expires_at.is_none_or(|at| at > Timestamp::now())
    }
}

#[model(table = "quebec_guardian_links")]
pub struct GuardianLink {
    pub id: i64,
    pub minor_type: String,
    pub minor_id: String,
    pub guardian_type: String,
    pub guardian_id: String,
    pub relationship: Option<String>,
    pub verified_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl GuardianLink {
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.verified_at.is_some() && self.revoked_at.is_none()
    }

    /// The link was checked.
    ///
    /// # Errors
    ///
    /// When the update fails.
    pub async fn verify(&mut self) -> laravel::Result<()> {
        update!(self {
            verified_at: Some(Timestamp::now())
        })
        .await
    }

    /// # Errors
    ///
    /// When the update fails.
    pub async fn revoke(&mut self) -> laravel::Result<()> {
        update!(self {
            revoked_at: Some(Timestamp::now())
        })
        .await
    }
}

/// Record the result of an age check. Pass the age, never the document.
///
/// # Errors
///
/// For an age outside 0..=130, or when the insert fails.
pub async fn assure(
    subject: &Subject,
    age: u32,
    method: AssuranceMethod,
    provider: Option<&str>,
) -> laravel::Result<AgeAssurance> {
    if age > 130 {
        return Err(laravel::Error::msg(format!("Invalid age [{age}].")));
    }
    let valid_for = config()
        .valid_for
        .iter()
        .find(|(m, _)| *m == method)
        .and_then(|(_, span)| *span);
    let expires_at = match valid_for {
        Some(span) => Some(
            Timestamp::now()
                .to_zoned_datetime(TimeZone::UTC)
                .checked_add(span)?
                .timestamp(),
        ),
        None => None,
    };
    create!(AgeAssurance {
        subject_type: subject.kind.clone(),
        subject_id: subject.id.clone(),
        age: i64::from(age),
        method: method.as_str(),
        provider: provider.map(str::to_owned),
        assured_at: Timestamp::now(),
        expires_at,
    })
    .await
}

/// The subject's age and whether a reliable method backs it. Reliable results outweigh
/// self-declaration; among the counted results, the youngest wins (the most protective reading).
async fn decide(subject: Option<&Subject>) -> laravel::Result<(Option<i64>, bool)> {
    let Some(subject) = subject else {
        return Ok((None, false));
    };
    let valid: Vec<AgeAssurance> = AgeAssurance::query()
        .filter(
            AgeAssurance::subject_type.eq(subject.kind.as_str())
                & AgeAssurance::subject_id.eq(subject.id.as_str()),
        )
        .get()
        .await?
        .into_iter()
        .filter(AgeAssurance::is_valid)
        .collect();
    let reliable_methods: Vec<&str> = config()
        .reliable_methods
        .iter()
        .map(|m| m.as_str())
        .collect();
    let reliable: Vec<&AgeAssurance> = valid
        .iter()
        .filter(|a| reliable_methods.contains(&a.method.as_str()))
        .collect();
    let counted: Vec<&AgeAssurance> = if reliable.is_empty() {
        valid.iter().collect()
    } else {
        reliable.clone()
    };
    let age = counted.iter().map(|a| a.current_age()).min();
    Ok((age, !reliable.is_empty()))
}

/// The current age, `None` when unknown.
///
/// # Errors
///
/// When the query fails.
pub async fn age(subject: Option<&Subject>) -> laravel::Result<Option<i64>> {
    Ok(decide(subject).await?.0)
}

/// A reliable method says 18 or more.
///
/// # Errors
///
/// When the query fails.
pub async fn is_verified_adult(subject: Option<&Subject>) -> laravel::Result<bool> {
    let (age, reliable) = decide(subject).await?;
    Ok(reliable && age.is_some_and(|age| age >= 18))
}

/// A known minor, or nobody knows and the service is likely used by children.
///
/// # Errors
///
/// When the query fails.
pub async fn treat_as_minor(subject: Option<&Subject>) -> laravel::Result<bool> {
    Ok(match age(subject).await? {
        Some(age) => age < 18,
        None => config().likely_access,
    })
}

/// Under this age, consent comes from the person having parental authority or the tutor (ss. 4.1
/// and 14): 14.
#[must_use]
pub fn consent_age() -> u32 {
    config().consent_age
}

/// Under the consent age (unknown counts as under when `likely_access`).
///
/// # Errors
///
/// When the query fails.
pub async fn below_consent_age(subject: Option<&Subject>) -> laravel::Result<bool> {
    Ok(match age(subject).await? {
        Some(age) => age < i64::from(consent_age()),
        None => config().likely_access,
    })
}

/// Personal information about a minor under 14 may not be collected from them, nor used on their
/// consent alone, without the consent of the person having parental authority or the tutor,
/// unless collecting it is clearly for the minor's benefit (ss. 4.1 and 14). Here: a verified
/// guardian link.
///
/// # Errors
///
/// When the query fails.
pub async fn needs_parental_consent(subject: &Subject) -> laravel::Result<bool> {
    Ok(below_consent_age(Some(subject)).await? && !has_guardian(subject).await?)
}

/// # Errors
///
/// When the query fails.
pub async fn can_consent(subject: Option<&Subject>) -> laravel::Result<bool> {
    match subject {
        Some(subject) => Ok(!needs_parental_consent(subject).await?),
        None => Ok(false),
    }
}

/// Profiling technology is off by default (s. 8.1) and the highest confidentiality settings apply
/// by default (s. 9.1): keep it for verified adults.
///
/// # Errors
///
/// When the query fails.
pub async fn allows_profiling(subject: Option<&Subject>) -> laravel::Result<bool> {
    is_verified_adult(subject).await
}

fn active_links(minor: &Subject) -> db::Condition {
    GuardianLink::minor_type.eq(minor.kind.as_str())
        & GuardianLink::minor_id.eq(minor.id.as_str())
        & col("verified_at").is_not_null()
        & col("revoked_at").is_null()
}

/// # Errors
///
/// When the query fails.
pub async fn has_guardian(minor: &Subject) -> laravel::Result<bool> {
    GuardianLink::query()
        .filter(active_links(minor))
        .exists()
        .await
}

/// Link a minor to the person having parental authority or the tutor. Only a `verified` link
/// counts (or call [`GuardianLink::verify`] once checked).
///
/// # Errors
///
/// When the insert fails.
pub async fn link(
    minor: &Subject,
    guardian: &Subject,
    relationship: Option<&str>,
    verified: bool,
) -> laravel::Result<GuardianLink> {
    create!(GuardianLink {
        minor_type: minor.kind.clone(),
        minor_id: minor.id.clone(),
        guardian_type: guardian.kind.clone(),
        guardian_id: guardian.id.clone(),
        relationship: relationship.map(str::to_owned),
        verified_at: verified.then(Timestamp::now),
        revoked_at: None::<Timestamp>,
    })
    .await
}

/// The minor's active guardians.
///
/// # Errors
///
/// When the query fails.
pub async fn guardians(minor: &Subject) -> laravel::Result<Vec<Subject>> {
    Ok(GuardianLink::query()
        .filter(active_links(minor))
        .get()
        .await?
        .into_iter()
        .map(|link| Subject::new(link.guardian_type, link.guardian_id))
        .collect())
}

/// Subjects with a valid age result below the consent age and no verified guardian.
///
/// # Errors
///
/// When a query fails.
pub async fn missing_parental_consent() -> laravel::Result<Vec<Subject>> {
    // ponytail: loads every valid result; paginate by subject if the table grows large.
    let mut subjects: Vec<Subject> = Vec::new();
    for assurance in AgeAssurance::query()
        .order_by(AgeAssurance::id.asc())
        .get()
        .await?
    {
        let valid = assurance.is_valid();
        let subject = Subject::new(assurance.subject_type, assurance.subject_id);
        if valid && !subjects.contains(&subject) {
            subjects.push(subject);
        }
    }
    let mut missing = Vec::new();
    for subject in subjects {
        if needs_parental_consent(&subject).await? {
            missing.push(subject);
        }
    }
    Ok(missing)
}

/// Lets only reliably verified adults through: the others go to `QUEBEC_MINORS_VERIFY_URL`, or
/// get a 403.
pub struct EnsureVerifiedAdult<U>(PhantomData<fn() -> U>);

impl<U> EnsureVerifiedAdult<U> {
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U> Default for EnsureVerifiedAdult<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> Clone for EnsureVerifiedAdult<U> {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl<U: Authenticatable> Middleware for EnsureVerifiedAdult<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let subject = request.user::<U>().await?.as_ref().map(Subject::of);
        if is_verified_adult(subject.as_ref()).await? {
            return Ok(next.run(request).await);
        }
        let wants_json = request
            .header("accept")
            .is_some_and(|accept| accept.contains("json"));
        match config().verify_url {
            Some(url) if !wants_json => Ok(Redirect::to(url).into_response()),
            _ => Err(laravel::abort_with(403, "Age verification required.")),
        }
    }
}

/// `quebec:minors [--json]`: users under 14 without a verified person having parental authority.
/// Fails (exit code) when there are any.
#[derive(clap::Parser)]
#[command(
    name = "quebec:minors",
    about = "List users under 14 without a verified person having parental authority (Quebec Law 25, ss. 4.1 and 14)"
)]
pub struct MinorsCommand {
    #[arg(long)]
    json: bool,
}

#[laravel::console::command]
impl MinorsCommand {
    async fn handle(self) -> laravel::Result<()> {
        let mut rows = Vec::new();
        for subject in missing_parental_consent().await? {
            let age = age(Some(&subject)).await?;
            rows.push(json!({ "type": subject.kind, "id": subject.id, "age": age }));
        }
        if self.json {
            println!("{:#}", json!(rows));
        } else {
            println!(
                "{} user(s) under the consent age ({}) without parental consent.",
                rows.len(),
                consent_age()
            );
            for row in &rows {
                println!("  {}#{} age {}", row["type"], row["id"], row["age"]);
            }
        }
        if rows.is_empty() {
            Ok(())
        } else {
            Err(laravel::Error::msg("Parental consent missing."))
        }
    }
}

/// Registers the migration and `quebec:minors`.
pub struct QuebecMinorsServiceProvider;

impl ServiceProvider for QuebecMinorsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        let defaults = MinorsConfig::default();
        config.set(MinorsConfig {
            consent_age: env
                .get("QUEBEC_MINORS_CONSENT_AGE")
                .unwrap_or(defaults.consent_age),
            likely_access: env.get("QUEBEC_MINORS_LIKELY_ACCESS").unwrap_or(true),
            verify_url: env
                .get::<String>("QUEBEC_MINORS_VERIFY_URL")
                .filter(|url| !url.is_empty()),
            ..defaults
        });
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.commands().add::<MinorsCommand>();
    }
}

laravel::db::migrations!(fn migrations = "database/migrations");
