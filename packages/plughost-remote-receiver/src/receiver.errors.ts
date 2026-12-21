/** Why the receiver could not connect; never shown as they are. */
export const RECEIVER_ERROR_MESSAGES = {
  OFFER_REFUSED: "The plugin server refused the viewer's offer.",
  NOT_AN_ANSWER: "The plugin server's reply to the viewer's offer is not an answer.",
} as const;
