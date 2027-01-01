use laravel::auth::{Access, policy};
use laravel::model::{Faker, HasMany, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::models::{Invitation, Membership, Project, Role, User};

#[model(route_key = "slug")]
pub struct Team {
    pub id: u64,
    pub name: String,
    /// Never changes, so links keep working after a rename.
    pub slug: String,
    /// Since when nothing of the team runs. Only we can change that, with `teams:suspend`.
    #[serde(skip)]
    pub suspended_at: Option<Timestamp>,
    /// What the team is told about it.
    #[serde(skip)]
    pub suspended_why: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[has_many]
    pub memberships: HasMany<Membership>,
    #[has_many]
    pub invitations: HasMany<Invitation>,
    #[has_many]
    pub projects: HasMany<Project>,
}

impl Team {
    pub async fn role_of(&self, user: &User) -> laravel::Result<Option<Role>> {
        Role::of(user.id, self.id).await
    }
}

pub struct TeamPolicy;

#[policy]
impl TeamPolicy {
    pub async fn view(user: &User, team: &Team) -> laravel::Result<Access> {
        Role::check_member(user, team.id).await
    }

    /// Rename the team, invite people and create projects.
    pub async fn manage(user: &User, team: &Team) -> laravel::Result<Access> {
        Role::check(user, team.id, Role::manages).await
    }

    pub async fn delete(user: &User, team: &Team) -> laravel::Result<Access> {
        Role::check(user, team.id, |role| role == Role::Owner).await
    }

    /// Only owners may make someone an owner.
    pub async fn invite(user: &User, team: &Team, role: &Role) -> laravel::Result<Access> {
        Role::check(user, team.id, |mine| mine.may_assign(*role)).await
    }
}

#[factory(Team)]
pub struct TeamFactory;

impl TeamFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Team> {
        create!(Team {
            name: fake.company(),
            slug: fake.unique().slug(),
        })
    }
}
