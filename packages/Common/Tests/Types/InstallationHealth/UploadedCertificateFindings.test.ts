/**
 * Admin Health's uploaded certificates (#12972): the certificates projects
 * uploaded for their custom domains that expire within two weeks, or have,
 * as one finding worth a look - only each project can upload a renewed
 * one - naming the domains and linking each project.
 */

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthUploadedCertificates,
  UPLOADED_CERTIFICATE_ADMIN_WARNING_DAYS,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { describe, expect, test } from "@jest/globals";

function findingsOf(
  projects: Array<InstallationHealthUploadedCertificates> | null | undefined,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.uploadedCertificateFindings({
    uploadedCertificatesExpiring: projects,
  } as unknown as InstallationHealthFacts);
}

describe("Admin Health's uploaded certificates", () => {
  test("counts those expiring within two weeks", () => {
    expect(UPLOADED_CERTIFICATE_ADMIN_WARNING_DAYS).toBe(14);
  });

  test("certificates of two projects are one finding worth a look, grouped by project, each linking its project", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        projectId: "project-acme",
        projectName: "Acme",
        domains: ["status.acme.com", "forms.acme.com"],
      },
      {
        projectId: "project-globex",
        projectName: "Globex",
        domains: ["status.globex.com"],
      },
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.UploadedCertificatesExpiring,
      level: InstallationHealthLevel.Warn,
      title: "Uploaded certificates",
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.projects,
      links: [
        {
          text: "Acme: status.acme.com, forms.acme.com",
          adminPath: "/admin/projects/project-acme",
        },
        {
          text: "Globex: status.globex.com",
          adminPath: "/admin/projects/project-globex",
        },
      ],
    });
    expect(findings[0]!.sentence).toBe(
      "Certificates that projects uploaded for their custom domains expire within 14 days, or have expired (3 certificates): status.acme.com, forms.acme.com, status.globex.com.",
    );
    expect(findings[0]!.fixSentence).toContain(
      "each project uploads a renewed certificate on its Custom Domains page",
    );
  });

  test("one certificate is counted as one, and a project without a name goes by its id", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        projectId: "project-acme",
        projectName: "",
        domains: ["status.acme.com"],
      },
    ]);

    expect(findings[0]!.sentence).toBe(
      "Certificates that projects uploaded for their custom domains expire within 14 days, or have expired (1 certificate): status.acme.com.",
    );
    expect(findings[0]!.links).toEqual([
      {
        text: "project-acme: status.acme.com",
        adminPath: "/admin/projects/project-acme",
      },
    ]);
  });

  test("none, none read, or a reader that does not ask: no finding", () => {
    expect(findingsOf([])).toEqual([]);
    expect(findingsOf(null)).toEqual([]);
    expect(findingsOf(undefined)).toEqual([]);
    expect(
      findingsOf([
        { projectId: "project-acme", projectName: "Acme", domains: [] },
      ]),
    ).toEqual([]);
  });
});
