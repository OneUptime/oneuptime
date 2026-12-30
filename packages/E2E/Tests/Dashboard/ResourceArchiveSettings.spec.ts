import { BASE_URL } from "../../Config";
import {
  gotoProjectPage,
  registerAndCreateProject,
} from "./Helpers/ProductOnboarding";
import { APIResponse, Locator, Page, expect, test } from "@playwright/test";
import URL from "Common/Types/API/URL";

interface ResourceCase {
  product: string;
  apiPath: string;
  identifierField: string;
  singularName: string;
  /*
   * The product's list, where archiving lands, when it is not the product's
   * own address: App Platforms opens on its Overview and lists its
   * environments at environments.
   */
  listPage?: string;
}

const resources: Array<ResourceCase> = [
  {
    product: "rum",
    apiPath: "rum-application",
    identifierField: "appIdentifier",
    singularName: "application",
  },
  /*
   * A cloud resource made without a kind is an environment, App Platforms'
   * (Cloud keeps the resources of its connected accounts).
   */
  {
    product: "app-platforms",
    apiPath: "cloud-resource",
    identifierField: "resourceIdentifier",
    singularName: "cloud environment",
    listPage: "environments",
  },
  {
    product: "serverless",
    apiPath: "serverless-function",
    identifierField: "functionIdentifier",
    singularName: "function",
  },
];

const urlFor: (path: string) => string = (path: string): string => {
  return URL.fromString(BASE_URL.toString()).addRoute(path).toString();
};

/*
 * Real navigation, confirmation dialogs and persisted archive state. Each
 * test owns its project, which also removes its resource during cleanup.
 */
test.describe("Resource archive actions live in Settings", () => {
  for (const resource of resources) {
    test(`${resource.product}: archive and restore through Settings`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const projectId: string = await registerAndCreateProject({
        page,
        projectNamePrefix: `E2E Archive Settings ${resource.product}`,
        preferredPlanName: "Growth",
        enablePaidUsage: false,
      });

      try {
        const resourceName: string = `Archive settings ${resource.product}`;
        const createResponse: APIResponse = await page.request.post(
          urlFor(`/api/${resource.apiPath}`),
          {
            headers: { tenantid: projectId },
            data: {
              data: {
                projectId,
                name: resourceName,
                [resource.identifierField]: `archive-settings-${resource.product}`,
              },
            },
          },
        );
        expect(createResponse.ok(), await createResponse.text()).toBe(true);

        interface ResourceRecord {
          _id: string;
          name: string;
          isArchived: boolean;
        }

        const readResource: () => Promise<ResourceRecord> =
          async (): Promise<ResourceRecord> => {
            const response: APIResponse = await page.request.post(
              urlFor(`/api/${resource.apiPath}/get-list`),
              {
                headers: { tenantid: projectId },
                data: {
                  query: { projectId, name: resourceName },
                  select: { _id: true, name: true, isArchived: true },
                  limit: 2,
                  skip: 0,
                  sort: {},
                },
              },
            );
            expect(response.ok(), await response.text()).toBe(true);
            const body: { data: Array<ResourceRecord> } = await response.json();
            expect(body.data).toHaveLength(1);
            return body.data[0]!;
          };

        const record: ResourceRecord = await readResource();
        expect(record.isArchived).toBe(false);
        const productPath: string = `/dashboard/${projectId}/${resource.product}`;
        const listPath: string = resource.listPage
          ? `${productPath}/${resource.listPage}`
          : productPath;
        const overviewUrl: string = urlFor(`${productPath}/${record._id}`);
        const settingsUrl: string = `${overviewUrl}/settings`;
        const settingsLink: Locator = page.locator(
          `a[href='${productPath}/${record._id}/settings']`,
        );
        /*
         * The resource's Settings page sits in Advanced, with the other
         * pages that change the record (it was the only entry of a Settings
         * section of its own name, #9134). Advanced starts folded down to
         * its title, like every rarely used section: its rows are hidden
         * until the section is opened.
         */
        const settingsSectionToggle: Locator = page
          .locator(
            "[data-testid='side-menu'][aria-label='Pages in this section']",
          )
          .locator(
            "xpath=.//h6[normalize-space(.)='Advanced']/ancestor::button[1]",
          );

        await gotoProjectPage({
          page,
          projectId,
          url: overviewUrl,
          ready: settingsSectionToggle,
        });
        await expect(settingsSectionToggle).toHaveAttribute(
          "aria-expanded",
          "false",
        );
        await expect(settingsLink.first()).toBeHidden();
        await settingsSectionToggle.click();
        await expect(settingsLink.first()).toBeVisible();
        await expect(
          page.getByRole("heading", { name: resourceName, exact: true }),
        ).toBeVisible();
        /*
         * Named exactly, matching the assertion made on the Settings page
         * below. A loose /^Archive/ match also caught the page's own title
         * heading, because the resource this test creates is itself called
         * "Archive settings <product>" - so the check failed on every product
         * while the card it is about was correctly absent.
         */
        await expect(
          page.getByRole("heading", {
            name: `Archive ${resource.singularName}`,
            exact: true,
          }),
        ).toHaveCount(0);
        await expect(
          page.getByRole("button", { name: "Archive", exact: true }),
        ).toHaveCount(0);

        await settingsLink.first().click();
        await expect(page).toHaveURL(settingsUrl);
        await expect(
          page.getByRole("heading", {
            name: `Archive ${resource.singularName}`,
            exact: true,
          }),
        ).toBeVisible();
        // A bookmarked Settings URL also resolves after a full reload.
        await page.reload();
        const archive: Locator = page.getByRole("button", {
          name: "Archive",
          exact: true,
        });
        await expect(archive).toBeEnabled();
        await archive.click();
        const modal: Locator = page.getByTestId("modal");
        await expect(modal).toBeVisible();
        await modal
          .getByRole("button", { name: "Cancel", exact: true })
          .click();
        await expect(modal).toBeHidden();
        expect((await readResource()).isArchived).toBe(false);

        await archive.click();
        await modal.getByTestId("modal-footer-submit-button").click();
        await expect(page).toHaveURL(urlFor(listPath));
        expect((await readResource()).isArchived).toBe(true);

        // Archived resources remain directly accessible for restoration.
        await page.goto(settingsUrl);
        await page
          .getByRole("button", { name: "Unarchive", exact: true })
          .click();
        await modal.getByTestId("modal-footer-submit-button").click();
        await expect(modal).toBeHidden();
        await expect(archive).toBeVisible();
        await expect(page).toHaveURL(settingsUrl);
        expect((await readResource()).isArchived).toBe(false);
      } finally {
        const response: APIResponse = await page.request.delete(
          urlFor(`/api/project/${projectId}`),
          { headers: { tenantid: projectId } },
        );
        expect(response.ok(), "Temporary archive project is deleted").toBe(
          true,
        );
      }
    });
  }
});
