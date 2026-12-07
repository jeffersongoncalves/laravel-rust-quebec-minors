use laravel::config::Env;
use laravel::testing::prelude::*;
use laravel_rust_privacy::Subject;
use laravel_rust_quebec_minors::{
    AssuranceMethod, QuebecMinorsServiceProvider, age, allows_profiling, assure, below_consent_age,
    can_consent, consent_age, guardians, is_verified_adult, link, missing_parental_consent,
    needs_parental_consent, treat_as_minor,
};

fn app() -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            (
                "APP_KEY",
                "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            ),
            ("DB_CONNECTION", "primary"),
            ("DATABASE_URL", "sqlite::memory:"),
        ]))
        .with_providers(|providers| {
            providers.add(QuebecMinorsServiceProvider);
        })
        .refresh_database()
        .create()
}

#[tokio::test]
async fn consent_age_guardians_and_profiling() {
    app()
        .scope(async || {
            assert_eq!(consent_age(), 14);

            let ana = Subject::new("User", 1);
            let mom = Subject::new("User", 2);

            assert_eq!(age(Some(&ana)).await?, None);
            assert!(treat_as_minor(Some(&ana)).await?, "likely access");
            assert!(!can_consent(None).await?);
            assert!(
                assure(&ana, 131, AssuranceMethod::Document, None)
                    .await
                    .is_err()
            );

            assure(&ana, 30, AssuranceMethod::SelfDeclaration, None).await?;
            assert!(
                !is_verified_adult(Some(&ana)).await?,
                "self-declaration isn't reliable"
            );
            assert!(!allows_profiling(Some(&ana)).await?);

            assure(&ana, 13, AssuranceMethod::Document, Some("idnow")).await?;
            assert_eq!(age(Some(&ana)).await?, Some(13), "reliable result wins");
            assert!(below_consent_age(Some(&ana)).await?);
            assert!(needs_parental_consent(&ana).await?);
            assert_eq!(
                missing_parental_consent().await?,
                std::slice::from_ref(&ana)
            );

            let mut pending = link(&ana, &mom, Some("mother"), false).await?;
            assert!(needs_parental_consent(&ana).await?, "unverified link");
            pending.verify().await?;
            assert!(can_consent(Some(&ana)).await?);
            assert_eq!(guardians(&ana).await?, std::slice::from_ref(&mom));
            assert!(missing_parental_consent().await?.is_empty());
            assert!(!allows_profiling(Some(&ana)).await?, "still a minor");

            let teen = Subject::new("User", 4);
            assure(&teen, 15, AssuranceMethod::OsSignal, None).await?;
            assert!(can_consent(Some(&teen)).await?, "14 or more consents alone");
            assert!(treat_as_minor(Some(&teen)).await?);
            assert!(!allows_profiling(Some(&teen)).await?);

            let bob = Subject::new("User", 3);
            assure(&bob, 40, AssuranceMethod::VerifiableCredential, None).await?;
            assert!(is_verified_adult(Some(&bob)).await?);
            assert!(allows_profiling(Some(&bob)).await?);
            assert!(can_consent(Some(&bob)).await?);
            Ok::<(), laravel::Error>(())
        })
        .await
        .unwrap();
}
