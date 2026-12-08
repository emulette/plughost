// What the page tells when something it asked for did not happen.
export const PAGE_ERRORS = {
  noSound: "The browser gave no sound to play the preview with",
  refused: (method, path, status) => `${method} ${path}: ${status}`,
};
