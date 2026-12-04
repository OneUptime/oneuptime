/*
 * HOW MANY RECORDS A DROPDOWN OF RECORDS LISTS AT A TIME (#12413).
 *
 * An EntityDropdown asks the server for this many at a time: the list it
 * opens on, in the field's order, and each search typed in it, by name. A
 * model form reads the same first page of each of its dropdowns before it
 * draws, so the list opens with no wait. It used to read up to 10,000 of
 * each, every time the form opened. A record past the first page is found
 * by typing its name, and the list says so when it is cut short
 * ("Search to find more.").
 *
 * In a module of its own so the form reads it without loading the
 * dropdown, which is a file of its own (LazyEntityDropdown).
 */
export const ENTITY_DROPDOWN_PAGE_SIZE: number = 50;
