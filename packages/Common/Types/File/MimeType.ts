// https://developer.mozilla.org/en-US/docs/Web/HTTP/Basics_of_HTTP/MIME_types/Common_types

enum MimeType {
  aac = "audio/aac",
  png = "image/png",
  jpg = "image/jpeg",
  jpeg = "image/jpeg",
  svg = "image/svg+xml",
  gif = "image/gif",
  webp = "image/webp",
  /*
   * Raster formats a browser or an API client can legitimately report but the
   * file picker never names. Listed so those uploads are not rejected outright
   * now that FileService validates fileType against this enum, and so rows
   * written before the picker normalised types are still servable.
   */
  ico = "image/x-icon",
  bmp = "image/bmp",
  tiff = "image/tiff",
  avif = "image/avif",
  heic = "image/heic",
  pdf = "application/pdf",
  doc = "application/msword",
  docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  txt = "text/plain",
  md = "text/markdown",
  csv = "text/csv",
  rtf = "application/rtf",
  odt = "application/vnd.oasis.opendocument.text",
  json = "application/json",
  zip = "application/zip",
  xls = "application/vnd.ms-excel",
  xlsx = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  ods = "application/vnd.oasis.opendocument.spreadsheet",
  ppt = "application/vnd.ms-powerpoint",
  pptx = "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  odp = "application/vnd.oasis.opendocument.presentation",
  /*
   * Browser-playable video formats for inline Markdown uploads.
   */
  mp4 = "video/mp4",
  webm = "video/webm",
  mov = "video/quicktime",
  ogv = "video/ogg",

  /*
   * A packet capture, as a probe uploads it (PacketCapture). The type
   * Wireshark and tcpdump register for the libpcap file format.
   */
  pcap = "application/vnd.tcpdump.pcap",

  // TODO add more mime types.
}

export default MimeType;
