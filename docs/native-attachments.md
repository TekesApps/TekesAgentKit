# Native composer attachments ([#34](https://github.com/TekesApps/TekesAgentKit/issues/34))

The host opts in with `set_local_files_picker`. File selection, editor paste and card drop share a single staging path. The legacy picker and workspace references remain explicit text references. AgentKit never infers local access from a harness name or follows an arbitrary Markdown target.

A draft stores display metadata and opaque IDs only. A window's Run binding owns selected sources, decoded facts and upload receipts in memory. Project changes preserve drafts with attachments independently. Staging reads bounded regular files off the UI thread. Failures remain removable and retry requires user action. After session creation, resolve only the captured items for that endpoint and session, check the connected policy and send ordered inline images and file receipts. Never submit a partial batch or automatically retry an uncertain mutation. Keep successful uploads for explicit retry within that session and epoch. Release staged data on removal or admission.

Live and restored history use admitted file metadata and message attachments in recorded order. Read an image only on explicit request from that message's authorized inline bytes or negotiated session read. Show an unavailable state on failure. Keep image data out of the additional persisted UI state. Unsent drafts remain process-local.

Native acceptance belongs to the host. Exercise file selection and cancellation, multi-file drop, text and image paste, project and session transitions, first-send creation, retry after failure, restored attachments and stale-response isolation.

## Integration and limits

Before building the Run or standalone Composer container, call `workbench.set_local_files_picker(tekes_ui_app_host::pick_files)`. A canceled picker contributes no inputs. The separate `set_local_file_picker` hook supplies a text reference only. The two are intentionally distinct because an endpoint usually cannot open paths on the client.

The native staging ceiling is 8 MiB per item. Image inputs use PNG, JPEG, GIF or WebP and the session's current inline image policy. Generic file uploads require `session.uploadFile`. A prompt contains the upload's `receiptId`. A history preview uses the admitted `attachmentId` instead. An explicit preview action reads an image through `session.attachment`, or up to 1,024 UTF-8 characters of a downloaded file through `session.fileAttachment`. Binary documents do not launch an external viewer. A missing read capability leaves the history label available. The DSH adapter currently has no generic file read. A loaded image is also available to styled Markdown in the same turn under its exact public attachment ID. Arbitrary paths and URLs remain unresolved.

The apphost tests in `presets_and_model_feedback` use the session fixture to inspect prompt parts, partial upload recovery and a fresh runtime's history reads. The Run adapter unit test exercises picker reentry and stale removal actions. The product host owns native pasteboard, drop and live endpoint evidence.
