use super::*;
use panorama_core::addons::SearchStream;

impl Services {
    /// Deliver merged search snapshots from a Tokio producer.
    pub fn search(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        query: String,
    ) -> (
        Job<()>,
        mpsc::UnboundedReceiver<ResourceEvent<Vec<FilmDetails>>>,
    ) {
        self.search_with(addons, query, AddonClient::search)
    }

    /// [`Self::search`] for someone's name, filling in the credits that say what is theirs.
    pub fn search_person(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        name: String,
    ) -> (
        Job<()>,
        mpsc::UnboundedReceiver<ResourceEvent<Vec<FilmDetails>>>,
    ) {
        self.search_with(addons, name, AddonClient::search_person)
    }

    /// Each addon's search results as it answers, for finding one film fast.
    pub fn search_each(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        query: String,
    ) -> (
        Job<()>,
        mpsc::UnboundedReceiver<ResourceEvent<Vec<FilmDetails>>>,
    ) {
        self.search_with(addons, query, AddonClient::search_each)
    }

    fn search_with(
        self: &Arc<Self>,
        addons: Arc<[Descriptor]>,
        query: String,
        ask: fn(&AddonClient, &[Descriptor], &str) -> SearchStream,
    ) -> (
        Job<()>,
        mpsc::UnboundedReceiver<ResourceEvent<Vec<FilmDetails>>>,
    ) {
        let (sender, receiver) = mpsc::unbounded();
        let services = self.clone();
        let job = self.runtime.spawn(async move {
            let Some(client) = &services.addons else {
                let _ =
                    sender.unbounded_send(ResourceEvent::Fresh(crate::fixtures::search(&query)));
                return;
            };
            let mut stream = ask(&client.reusing(), &addons, &query);
            while let Some(event) = stream.next().await {
                if sender.unbounded_send(event).is_err() {
                    break;
                }
            }
        });
        (Job(job), receiver)
    }
}
