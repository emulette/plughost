// Why the package's build and check scripts stop.
export const SCRIPT_ERROR_MESSAGES = {
  twoDefinitions: (name) => `the schemas hold two definitions named ${name}`,
  rootStillNamed: (name) => `the types still name ${name}`,
  noLicenseAllowList: "deny.toml has no license allow list",
  licensesRefused: (refused) => `licenses not allowed:\n${refused.join("\n")}`,
  fileNotShipped: (file) => `the package does not ship ${file}`,
  strayFiles: (stray) => `the package ships ${stray.join(", ")}`,
};
