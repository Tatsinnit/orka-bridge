use crate::{early::invalid, linux::read_regular};
use bridge_runtime_protocol::Uuid;
use serde::Deserialize;
use std::{
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::Command,
    sync::{Arc, OnceLock},
};

const STATE: &str = "/var/lib/bridge";
const DESCRIPTOR: &str = "/var/lib/bridge/cluster.json";
pub(crate) const IMAGE_INPUTS: &str = "/opt/bridge/bundle/inputs.json";
const LIMIT: u64 = 4096;
const IMAGE_INPUTS_LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Backend {
    Kind,
    K3sHost,
}

impl Backend {
    fn kind() -> Self {
        Self::Kind
    }

    /// The backend this image was built for, from its own input lock. Omitting `engine` means kind,
    /// as in the lifecycle's lock validator.
    pub(crate) fn of_image(inputs: &Path) -> io::Result<Self> {
        #[derive(Deserialize)]
        struct Inputs {
            #[serde(default = "Backend::kind")]
            engine: Backend,
        }
        let bytes = read_regular(inputs, IMAGE_INPUTS_LIMIT)?;
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(invalid());
        }
        let inputs: Inputs = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        Ok(inputs.engine)
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Cluster {
    schema_version: String,
    installation_id: String,
    pub(crate) backend: Backend,
    pub(crate) context: String,
    pub(crate) kubeconfig: String,
    runtime_socket: String,
    node_name: String,
}

#[derive(Clone)]
pub struct Target {
    installation: Uuid,
    cluster: Arc<OnceLock<Cluster>>,
}

impl Target {
    pub fn new(installation: Uuid) -> Self {
        Self {
            installation,
            cluster: Arc::default(),
        }
    }
    pub(crate) fn get(&self) -> io::Result<&Cluster> {
        if let Some(cluster) = self.cluster.get() {
            return Ok(cluster);
        }
        let backend = Backend::of_image(Path::new(IMAGE_INPUTS))?;
        let cluster = Cluster::read(Path::new(STATE), backend, self.installation, 0)?;
        Ok(self.cluster.get_or_init(|| cluster))
    }
    #[cfg(test)]
    pub(crate) fn fixture(installation: Uuid, backend: Backend) -> Self {
        Self {
            installation,
            cluster: Arc::new(OnceLock::from(Cluster::expected(installation, backend))),
        }
    }
}

impl Cluster {
    fn expected(installation: Uuid, backend: Backend) -> Self {
        let name = format!("bridge-{}", installation.simple());
        let (prefix, socket, node_name) = match backend {
            Backend::Kind => (
                "kind",
                "/var/run/docker.sock",
                format!("{name}-control-plane"),
            ),
            Backend::K3sHost => ("k3s", "/run/k3s/containerd/containerd.sock", name.clone()),
        };
        Self {
            schema_version: "bridge-cluster/v1".into(),
            installation_id: installation.to_string(),
            backend,
            context: format!("{prefix}-{name}"),
            kubeconfig: "/var/lib/bridge/kubeconfig".into(),
            runtime_socket: socket.into(),
            node_name,
        }
    }

    fn read(root: &Path, backend: Backend, installation: Uuid, owner: u32) -> io::Result<Self> {
        let parent = fs::symlink_metadata(root)?;
        if !parent.is_dir() || parent.uid() != owner || parent.mode() & 0o022 != 0 {
            return Err(invalid());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
            .open(root.join("cluster.json"))?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != owner
            || meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT
            || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{')
        {
            return Err(invalid());
        }
        let cluster: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if installation.is_nil() || cluster != Self::expected(installation, backend) {
            return Err(invalid());
        }
        Ok(cluster)
    }

    pub(crate) fn accepts(&self, context: &str) -> bool {
        self.context == context
            || (self.backend == Backend::K3sHost && context == format!("kind-{}", self.node_name))
    }

    pub(crate) fn kmx(&self, child: &mut Command, model: bool) {
        child
            .env("KUBECONFIG", &self.kubeconfig)
            .env("KMX_HOME", "/var/lib/bridge/kmx");
        match self.backend {
            Backend::K3sHost => {
                child.env("KMX_CLUSTER_DESCRIPTOR", DESCRIPTOR);
            }
            Backend::Kind if model => {
                child
                    .env("KIND_CLUSTER", self.context.trim_start_matches("kind-"))
                    .env("CONTAINER_ENGINE", "docker")
                    .env("KIND_EXPERIMENTAL_PROVIDER", "docker")
                    .env("DOCKER_HOST", format!("unix://{}", self.runtime_socket));
            }
            Backend::Kind => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn data(id: Uuid) -> serde_json::Value {
        json!({
            "schemaVersion":"bridge-cluster/v1",
            "installationId":id,
            "backend":"k3s-host",
            "context":format!("k3s-bridge-{}",id.simple()),
            "kubeconfig":"/var/lib/bridge/kubeconfig",
            "nodeName":format!("bridge-{}",id.simple()),
            "runtimeSocket":"/run/k3s/containerd/containerd.sock"
        })
    }

    #[test]
    fn descriptor_is_bound_to_the_installation_and_the_entire_backend_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
        let owner = fs::metadata(root).unwrap().uid();
        let path = root.join("cluster.json");
        let id = Uuid::new_v4();
        let read = || Cluster::read(root, Backend::K3sHost, id, owner);
        assert!(read().is_err());
        let mut value = data(id);
        fs::write(&path, value.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read().unwrap().backend == Backend::K3sHost);
        assert!(Cluster::read(root, Backend::K3sHost, Uuid::new_v4(), owner).is_err());
        assert!(Cluster::read(root, Backend::K3sHost, id, owner.wrapping_add(1)).is_err());
        for field in [
            "backend",
            "installationId",
            "schemaVersion",
            "context",
            "kubeconfig",
            "runtimeSocket",
            "nodeName",
            "unknown",
        ] {
            let mut changed = value.clone();
            changed[field] = json!("invalid");
            fs::write(&path, changed.to_string()).unwrap();
            assert!(read().is_err(), "{field}");
        }
        let duplicate = value
            .to_string()
            .replacen('{', "{\"backend\":\"k3s-host\",", 1);
        fs::write(&path, duplicate).unwrap();
        assert!(read().is_err());
        fs::write(&path, format!("{value}{}", " ".repeat(LIMIT as usize))).unwrap();
        assert!(read().is_err());
        value["backend"] = json!("kind");
        value["context"] = json!(format!("kind-bridge-{}", id.simple()));
        value["nodeName"] = json!(format!("bridge-{}-control-plane", id.simple()));
        value["runtimeSocket"] = json!("/var/run/docker.sock");
        fs::write(&path, value.to_string()).unwrap();
        assert!(read().is_err());
        let kind = Cluster::read(root, Backend::Kind, id, owner).unwrap();
        assert!(kind.backend == Backend::Kind);
    }

    #[test]
    fn the_image_lock_selects_the_only_accepted_backend() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
        let owner = fs::metadata(root).unwrap().uid();
        let descriptor = root.join("cluster.json");
        let id = Uuid::new_v4();
        fs::write(&descriptor, data(id).to_string()).unwrap();
        fs::set_permissions(&descriptor, fs::Permissions::from_mode(0o600)).unwrap();
        let inputs = root.join("inputs.json");
        assert!(Backend::of_image(&inputs).is_err());
        fs::write(&inputs, r#"{"architecture":"amd64"}"#).unwrap();
        let kind = Backend::of_image(&inputs).unwrap();
        assert!(kind == Backend::Kind);
        assert!(Cluster::read(root, kind, id, owner).is_err());
        fs::write(&inputs, r#"{"engine":"k3s-host"}"#).unwrap();
        let k3s = Backend::of_image(&inputs).unwrap();
        assert!(Cluster::read(root, k3s, id, owner).is_ok());
        for invalid in [
            r#"{"engine":null}"#,
            r#"{"engine":"docker"}"#,
            r#"{"engine":"kind","engine":"k3s-host"}"#,
            "[]",
        ] {
            fs::write(&inputs, invalid).unwrap();
            assert!(Backend::of_image(&inputs).is_err(), "{invalid}");
        }
    }

    #[test]
    fn descriptor_rejects_unsafe_files_and_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
        let owner = fs::metadata(root).unwrap().uid();
        let path = root.join("cluster.json");
        let original = root.join("original");
        let id = Uuid::new_v4();
        let read = || Cluster::read(root, Backend::K3sHost, id, owner);
        fs::write(&original, data(id).to_string()).unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&original, &path).unwrap();
        assert!(read().is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(&original, &path).unwrap();
        assert!(read().is_err());
        fs::remove_file(&original).unwrap();
        assert!(read().is_ok());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read().is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(root, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(read().is_err());
    }
}
