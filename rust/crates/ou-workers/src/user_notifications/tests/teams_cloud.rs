//! What the jobs reach Microsoft Teams with - pages, messages in channels, on-call tags - is in the
//! cloud that `MICROSOFT_TEAMS_CLOUD` names, and asks nobody while it names none (#18621).

use super::*;
use crate::executors::workspace_summaries::workspace_bot_posts_of;
use crate::executors::workspace_user_groups::workspace_user_groups_of;

#[tokio::test]
async fn jobs_reach_microsoft_teams_in_the_cloud_that_the_setting_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let no_cloud = "MICROSOFT_TEAMS_CLOUD is \"gcc-hihg\", which names no Microsoft cloud. \
                    Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";
    for (setting, cloud, refused) in [
        ("", MicrosoftTeamsCloud::Commercial, None),
        ("gcc-high", MicrosoftTeamsCloud::GccHigh, None),
        ("gcc-hihg", MicrosoftTeamsCloud::Commercial, Some(no_cloud)),
    ] {
        let env = EnvSource::from_pairs([("MICROSOFT_TEAMS_CLOUD", setting)]);
        let pages = ChannelDispatcher::new(unreachable_pg_pool()?, None, &env, false, "");
        let deps = test_deps(unreachable_pg_pool()?).with_env(env);
        let (posts, tags) = (
            workspace_bot_posts_of(&deps),
            workspace_user_groups_of(&deps),
        );
        for client in [
            pages.teams_client(),
            posts.teams_client(),
            tags.teams_client(),
        ] {
            assert_eq!(client.cloud, cloud, "{setting}");
            let why = client.check_cloud().err().map(|error| error.to_string());
            assert_eq!(why.as_deref(), refused);
        }
    }
    Ok(())
}
